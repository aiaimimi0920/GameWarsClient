import Foundation
import WebKit

/// 弱引用回复代理：
/// - 消除 `WKUserContentController` 与 `WKWebViewConfiguration` 强引用循环；
/// - 基于 `WKScriptMessageHandlerWithReply` 将 `gamewars:init`、`gamewars:save:ack`、`gamewars:load:ack` 直接绑定至发起调用的文档 Promise，
///   彻底取代跨导航易串文档的 `evaluateJavaScript` 数据回传。
private final class WeakScriptMessageReplyProxy: NSObject, WKScriptMessageHandlerWithReply {
    weak var owner: GameWarsWebRuntime?
    init(owner: GameWarsWebRuntime) { self.owner = owner }
    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping (Any?, String?) -> Void
    ) {
        guard let owner else {
            replyHandler(nil, "GAMEWARS_RUNTIME_RELEASED")
            return
        }
        owner.handleScriptMessage(message, replyHandler: replyHandler)
    }
}

private final class WeakSchemeHandlerProxy: NSObject, WKURLSchemeHandler {
    weak var owner: GameWarsWebRuntime?
    init(owner: GameWarsWebRuntime) { self.owner = owner }
    func webView(_ webView: WKWebView, start urlSchemeTask: any WKURLSchemeTask) {
        owner?.startSchemeTask(urlSchemeTask)
    }
    func webView(_ webView: WKWebView, stop urlSchemeTask: any WKURLSchemeTask) {
        owner?.stopSchemeTask(urlSchemeTask)
    }
}

/// 线程安全 Scheme 任务注册表：一旦 `webView(_:stop:)` 或 `cancelAll()` 触发，后台完成回调无法认领任务，
/// 杜绝取消后调用 `didReceive/didFinish/didFailWithError` 引发 WebKit `NSInternalInconsistencyException` 崩溃。
private final class SchemeTaskRegistry: @unchecked Sendable {
    private let lock = NSLock()
    private var liveTaskIds = Set<ObjectIdentifier>()

    func register(_ task: any WKURLSchemeTask) {
        lock.lock()
        liveTaskIds.insert(ObjectIdentifier(task))
        lock.unlock()
    }

    func cancel(_ task: any WKURLSchemeTask) {
        lock.lock()
        liveTaskIds.remove(ObjectIdentifier(task))
        lock.unlock()
    }

    func cancelAll() {
        lock.lock()
        liveTaskIds.removeAll()
        lock.unlock()
    }

    func claimForSingleCompletion(_ task: any WKURLSchemeTask) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return liveTaskIds.remove(ObjectIdentifier(task)) != nil
    }
}

private struct ActiveMountState {
    let ticket: GameWarsPlayLaunchTicket
    let docToken: String
    var bootstrapped: Bool
}

/// 单实例 `WKWebView` 环形复用池：
/// - 每款游戏以 `gamewars-game://<publicationId>/<path>#gamewarsBoot=<bootToken>` 拥有独立 `WKSecurityOrigin` 与单次入口凭证；
/// - 入口文档完成唯一一次 `gamewars:sdk-hello` 握手后签发内存态 `docToken`，后续 `ready`/`save`/`load` 强制同时核验非空 `sessionId + docToken`，
///   且禁止主帧在开玩中途二次导航到其他文档；
/// - 存档读写在 Core 层强绑定 `(sessionId, authGeneration, saveNamespace, gameId)`。
public final class GameWarsWebRuntime: NSObject, WKNavigationDelegate {
    public static let customScheme = "gamewars-game"
    private static let maxBridgePayloadBytes = 2 * 1024 * 1024

    private let core: GameWarsCoreSession
    private let vfsQueue = DispatchQueue(label: "com.yamiyu.gamewars.vfs", qos: .userInteractive, attributes: .concurrent)
    private let taskRegistry = SchemeTaskRegistry()
    public private(set) var sharedWebView: WKWebView!

    private let stateLock = NSLock()
    private var activeMount: ActiveMountState?
    private var allowBlankTeardown = false
    private var isShutDown = false

    public var onFirstFrameReady: ((String) -> Void)?
    public var onBootFailed: ((String, String) -> Void)?
    public var onRendererTerminated: ((String?) -> Void)?

    public var hasActiveMount: Bool {
        currentMount() != nil
    }

    public init(core: GameWarsCoreSession) {
        self.core = core
        super.init()

        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.allowsInlineMediaPlayback = true
        config.mediaTypesRequiringUserActionForPlayback = []

        let schemeProxy = WeakSchemeHandlerProxy(owner: self)
        let messageProxy = WeakScriptMessageReplyProxy(owner: self)
        config.setURLSchemeHandler(schemeProxy, forURLScheme: Self.customScheme)
        config.userContentController.addScriptMessageHandler(
            messageProxy,
            contentWorld: .page,
            name: "gamewars"
        )

        let wv = WKWebView(frame: .zero, configuration: config)
        wv.navigationDelegate = self
        wv.isOpaque = false
        wv.backgroundColor = .clear
        wv.scrollView.isScrollEnabled = false
        wv.scrollView.bounces = false
        self.sharedWebView = wv
    }

    private func currentMount() -> ActiveMountState? {
        stateLock.lock()
        defer { stateLock.unlock() }
        return activeMount
    }

    private func claimOneTimeBootstrap(expectedSessionId: String, incomingBootToken: String) -> ActiveMountState? {
        guard !incomingBootToken.isEmpty else { return nil }
        stateLock.lock()
        defer { stateLock.unlock() }
        guard var mount = activeMount,
              !mount.bootstrapped,
              mount.ticket.sessionId == expectedSessionId,
              mount.ticket.bootToken == incomingBootToken else {
            return nil
        }
        mount.bootstrapped = true
        activeMount = mount
        return mount
    }

    private func verifyBootstrappedDocument(incomingSessionId: String?, incomingDocToken: String?) -> ActiveMountState? {
        guard let sid = incomingSessionId, !sid.isEmpty,
              let dtok = incomingDocToken, !dtok.isEmpty else {
            return nil
        }
        stateLock.lock()
        defer { stateLock.unlock() }
        guard let mount = activeMount,
              mount.bootstrapped,
              mount.ticket.sessionId == sid,
              mount.docToken == dtok else {
            return nil
        }
        return mount
    }

    @MainActor
    public func mountGame(ticket: GameWarsPlayLaunchTicket) {
        taskRegistry.cancelAll()
        let freshMount = ActiveMountState(
            ticket: ticket,
            docToken: UUID().uuidString.replacingOccurrences(of: "-", with: ""),
            bootstrapped: false
        )
        stateLock.lock()
        activeMount = freshMount
        allowBlankTeardown = false
        stateLock.unlock()

        let clean = ticket.entryPath.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        var comps = URLComponents()
        comps.scheme = Self.customScheme
        comps.host = ticket.publicationId.lowercased()
        comps.path = "/\(clean)"
        comps.queryItems = [
            URLQueryItem(name: "gamewarsHosted", value: "1"),
            URLQueryItem(name: "mode", value: ticket.mode),
            URLQueryItem(name: "slice", value: ticket.sliceId)
        ]
        comps.fragment = "gamewarsBoot=\(ticket.bootToken)"
        if let url = comps.url {
            sharedWebView.load(URLRequest(url: url))
        }
    }

    @MainActor
    public func sendLifecycle(state: String) {
        guard let mount = currentMount(), mount.bootstrapped else { return }
        let safeState = (state == "pause") ? "pause" : "resume"
        let payload: [String: Any] = [
            "protocol": "gamewars-bridge-v1",
            "sessionId": mount.ticket.sessionId,
            "type": "gamewars:lifecycle",
            "state": safeState
        ]
        guard let bytes = try? JSONSerialization.data(withJSONObject: payload),
              let json = String(data: bytes, encoding: .utf8) else {
            return
        }
        sharedWebView.evaluateJavaScript(
            "window.__gamewarsDeliverNativeMessage && window.__gamewarsDeliverNativeMessage(\(json));"
        )
    }

    @MainActor
    public func teardownActiveGame() {
        stateLock.lock()
        activeMount = nil
        allowBlankTeardown = true
        stateLock.unlock()
        taskRegistry.cancelAll()
        sharedWebView.stopLoading()
        sharedWebView.loadHTMLString("", baseURL: nil)
    }

    @MainActor
    public func shutdown() {
        stateLock.lock()
        if isShutDown {
            stateLock.unlock()
            return
        }
        isShutDown = true
        activeMount = nil
        stateLock.unlock()

        taskRegistry.cancelAll()
        sharedWebView.stopLoading()
        sharedWebView.configuration.userContentController.removeScriptMessageHandler(
            forName: "gamewars",
            contentWorld: .page
        )
        sharedWebView.navigationDelegate = nil
    }

    public func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = navigationAction.request.url else {
            decisionHandler(.cancel)
            return
        }
        if url.absoluteString == "about:blank" {
            stateLock.lock()
            let permittedBlank = allowBlankTeardown
            allowBlankTeardown = false
            stateLock.unlock()
            decisionHandler(permittedBlank ? .allow : .cancel)
            return
        }
        guard let mount = currentMount(),
              url.scheme?.lowercased() == Self.customScheme,
              url.host?.lowercased() == mount.ticket.publicationId.lowercased() else {
            decisionHandler(.cancel)
            return
        }
        if navigationAction.targetFrame?.isMainFrame == true {
            let expectedPath = "/" + mount.ticket.entryPath.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            // 握手前主帧仅允许导航至精确挂载的入口路径；握手后禁止主帧发生任何二次页面导航
            if mount.bootstrapped || url.path != expectedPath {
                decisionHandler(.cancel)
                return
            }
        }
        decisionHandler(.allow)
    }

    public func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        let crashedSid = currentMount()?.ticket.sessionId
        DispatchQueue.main.async { [weak self] in
            if let sid = crashedSid, self?.currentMount()?.ticket.sessionId == sid {
                self?.teardownActiveGame()
            }
            self?.onRendererTerminated?(crashedSid)
        }
    }

    fileprivate func startSchemeTask(_ urlSchemeTask: any WKURLSchemeTask) {
        let method = urlSchemeTask.request.httpMethod?.uppercased() ?? "GET"
        guard method == "GET" || method == "HEAD" else {
            urlSchemeTask.didFailWithError(URLError(.noPermissionsToReadFile))
            return
        }
        guard let url = urlSchemeTask.request.url,
              let ticket = currentMount()?.ticket else {
            urlSchemeTask.didFailWithError(URLError(.cancelled))
            return
        }

        let host = url.host ?? ""
        let trimmedPath = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let pubId: String
        let relPath: String
        if !host.isEmpty && host != "localhost" {
            pubId = ticket.publicationId.lowercased() == host.lowercased() ? ticket.publicationId : host
            relPath = trimmedPath
        } else {
            let parts = trimmedPath.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: true)
            guard parts.count == 2 else {
                urlSchemeTask.didFailWithError(URLError(.fileDoesNotExist))
                return
            }
            pubId = String(parts[0])
            relPath = String(parts[1])
        }

        guard pubId == ticket.publicationId, !relPath.isEmpty else {
            urlSchemeTask.didFailWithError(URLError(.noPermissionsToReadFile))
            return
        }

        let rangeHeader = urlSchemeTask.request.value(forHTTPHeaderField: "Range")
        let ifNoneMatch = urlSchemeTask.request.value(forHTTPHeaderField: "If-None-Match")
        let isHead = (method == "HEAD")
        taskRegistry.register(urlSchemeTask)

        vfsQueue.async { [weak self, core, taskRegistry] in
            if !isHead, (rangeHeader ?? "").isEmpty,
               let inm = ifNoneMatch, !inm.isEmpty, inm.utf8.count <= 512 {
                let meta = core.resolveVfs(
                    publicationId: pubId,
                    relativePath: relPath,
                    rangeHeader: nil,
                    headOnly: true
                )
                if meta.status == 200, Self.etagMatches(inm, etag: meta.etag) {
                    DispatchQueue.main.async {
                        guard self != nil, taskRegistry.claimForSingleCompletion(urlSchemeTask) else {
                            return
                        }
                        let headers: [String: String] = [
                            "ETag": meta.etag,
                            "Accept-Ranges": "bytes",
                            "Cache-Control": "private, no-cache",
                            "Access-Control-Allow-Origin": "\(Self.customScheme)://\(pubId.lowercased())"
                        ]
                        guard let response = HTTPURLResponse(
                            url: url,
                            statusCode: 304,
                            httpVersion: "HTTP/1.1",
                            headerFields: headers
                        ) else {
                            urlSchemeTask.didFailWithError(URLError(.cannotParseResponse))
                            return
                        }
                        urlSchemeTask.didReceive(response)
                        urlSchemeTask.didFinish()
                    }
                    return
                }
            }

            let asset = core.resolveVfs(
                publicationId: pubId,
                relativePath: relPath,
                rangeHeader: rangeHeader,
                headOnly: isHead
            )
            DispatchQueue.main.async {
                guard self != nil, taskRegistry.claimForSingleCompletion(urlSchemeTask) else {
                    return
                }
                let advertisedLength: UInt64
                if isHead {
                    if asset.status == 206,
                       let cr = asset.contentRange,
                       let span = cr.replacingOccurrences(of: "bytes ", with: "").split(separator: "/").first,
                       case let bounds = span.split(separator: "-"),
                       bounds.count == 2,
                       let start = UInt64(bounds[0]),
                       let end = UInt64(bounds[1]),
                       end >= start {
                        advertisedLength = end - start + 1
                    } else {
                        advertisedLength = asset.totalSize
                    }
                } else {
                    advertisedLength = UInt64(asset.data.count)
                }
                var headers: [String: String] = [
                    "Content-Type": asset.contentType,
                    "Content-Length": "\(advertisedLength)",
                    "Accept-Ranges": "bytes",
                    "ETag": asset.etag,
                    "X-Content-Type-Options": "nosniff",
                    "Access-Control-Allow-Origin": "\(Self.customScheme)://\(pubId.lowercased())"
                ]
                if let cr = asset.contentRange {
                    headers["Content-Range"] = cr
                }
                guard let response = HTTPURLResponse(
                    url: url,
                    statusCode: asset.status,
                    httpVersion: "HTTP/1.1",
                    headerFields: headers
                ) else {
                    urlSchemeTask.didFailWithError(URLError(.cannotParseResponse))
                    return
                }
                urlSchemeTask.didReceive(response)
                if !isHead && !asset.data.isEmpty {
                    urlSchemeTask.didReceive(asset.data)
                }
                urlSchemeTask.didFinish()
            }
        }
    }

    private static func cleanEtagToken(_ raw: Substring) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("W/") {
            return String(trimmed.dropFirst(2)).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        return trimmed
    }

    private static func etagMatches(_ ifNoneMatch: String, etag: String) -> Bool {
        let trimmed = ifNoneMatch.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed == "*" { return true }
        let target = cleanEtagToken(etag[...])
        return !target.isEmpty && trimmed.split(separator: ",").contains { cleanEtagToken($0) == target }
    }

    fileprivate func stopSchemeTask(_ urlSchemeTask: any WKURLSchemeTask) {
        taskRegistry.cancel(urlSchemeTask)
    }

    fileprivate func handleScriptMessage(
        _ message: WKScriptMessage,
        replyHandler: @escaping (Any?, String?) -> Void
    ) {
        guard message.name == "gamewars",
              message.frameInfo.isMainFrame,
              message.frameInfo.securityOrigin.`protocol`.lowercased() == Self.customScheme,
              let mountSnapshot = currentMount(),
              message.frameInfo.securityOrigin.host.lowercased() == mountSnapshot.ticket.publicationId.lowercased(),
              let body = message.body as? [String: Any],
              (body["protocol"] as? String) == "gamewars-bridge-v1",
              let type = body["type"] as? String else {
            replyHandler(nil, "GAMEWARS_UNAUTHORIZED_FRAME")
            return
        }

        if type == "gamewars:sdk-hello" {
            let bootTok = (body["bootToken"] as? String) ?? ""
            guard let claimed = claimOneTimeBootstrap(
                expectedSessionId: mountSnapshot.ticket.sessionId,
                incomingBootToken: bootTok
            ) else {
                replyHandler(nil, "GAMEWARS_BOOTSTRAP_TOKEN_REJECTED")
                return
            }
            let ticket = claimed.ticket
            let docToken = claimed.docToken
            vfsQueue.async { [weak self, core] in
                var presetObj: Any = NSNull()
                if ticket.mode == "slice", !ticket.presetPath.isEmpty {
                    let asset = core.resolveVfs(
                        publicationId: ticket.publicationId,
                        relativePath: ticket.presetPath,
                        rangeHeader: nil,
                        headOnly: false
                    )
                    guard asset.status == 200,
                          let parsed = try? JSONSerialization.jsonObject(with: asset.data) as? [String: Any] else {
                        DispatchQueue.main.async {
                            replyHandler(nil, "GAMEWARS_PRESET_LOAD_FAILED")
                            self?.onBootFailed?(ticket.sessionId, "加载爽点预设失败 (\(asset.status))")
                        }
                        return
                    }
                    presetObj = parsed
                }
                let rawInitial = core.loadSessionSlotRaw(sessionId: ticket.sessionId, slot: "progress")
                let parsedInitial = (try? JSONSerialization.jsonObject(with: Data(rawInitial.utf8))) as? [String: Any]
                let initialSaveObj: Any = ((parsedInitial?["result"] as? [String: Any])?["data"]) ?? NSNull()
                let context: [String: Any] = [
                    "sessionId": ticket.sessionId,
                    "mode": ticket.mode,
                    "sliceId": ticket.mode == "full" ? "" : ticket.sliceId,
                    "sliceTitle": ticket.sliceTitle,
                    "loadoutTags": ticket.mode == "full" ? [] : ticket.loadoutTags,
                    "presetPath": ticket.presetPath,
                    "preset": presetObj,
                    "initialSave": initialSaveObj
                ]
                DispatchQueue.main.async {
                    guard let self,
                          self.verifyBootstrappedDocument(
                              incomingSessionId: ticket.sessionId,
                              incomingDocToken: docToken
                          ) != nil else {
                        replyHandler(nil, "GAMEWARS_SESSION_EXPIRED")
                        return
                    }
                    replyHandler([
                        "protocol": "gamewars-bridge-v1",
                        "sessionId": ticket.sessionId,
                        "docToken": docToken,
                        "type": "gamewars:init",
                        "context": context
                    ], nil)
                }
            }
            return
        }

        // 所有特权运行时消息必须由已完成握手的同一入口文档发送，且携带精确非空 sessionId + docToken
        guard let verified = verifyBootstrappedDocument(
            incomingSessionId: body["sessionId"] as? String,
            incomingDocToken: body["docToken"] as? String
        ) else {
            replyHandler(nil, "GAMEWARS_DOCUMENT_NOT_AUTHORIZED")
            return
        }
        let ticket = verified.ticket
        let docToken = verified.docToken

        switch type {
        case "gamewars:boot-error":
            let reason = (body["reason"] as? String) ?? "BOOT_ERROR"
            replyHandler(["ok": true], nil)
            DispatchQueue.main.async { [weak self] in
                self?.onBootFailed?(ticket.sessionId, reason)
            }

        case "gamewars:ready":
            replyHandler(["ok": true], nil)
            DispatchQueue.main.async { [weak self] in
                guard let self,
                      self.verifyBootstrappedDocument(
                          incomingSessionId: ticket.sessionId,
                          incomingDocToken: docToken
                      ) != nil else { return }
                self.onFirstFrameReady?(ticket.sessionId)
            }

        case "gamewars:save":
            guard let reqId = body["reqId"] as? String, !reqId.isEmpty else {
                replyHandler(nil, "MISSING_REQ_ID")
                return
            }
            let slot = String(((body["slot"] as? String) ?? "progress").prefix(64))
            let dataObj = body["data"] ?? NSNull()
            guard JSONSerialization.isValidJSONObject([dataObj]),
                  let rawData = try? JSONSerialization.data(withJSONObject: dataObj, options: [.fragmentsAllowed]),
                  rawData.count <= Self.maxBridgePayloadBytes,
                  let dataJson = String(data: rawData, encoding: .utf8) else {
                replyHandler([
                    "protocol": "gamewars-bridge-v1",
                    "sessionId": ticket.sessionId,
                    "type": "gamewars:save:ack",
                    "reqId": reqId,
                    "ok": false,
                    "error": "INVALID_OR_OVERSIZED_SAVE_PAYLOAD"
                ], nil)
                return
            }
            vfsQueue.async { [weak self, core] in
                let rawAck = core.saveSessionSlotRaw(
                    sessionId: ticket.sessionId,
                    slot: slot,
                    dataJson: dataJson
                )
                let parsed = (try? JSONSerialization.jsonObject(with: Data(rawAck.utf8))) as? [String: Any]
                let ok = (parsed?["ok"] as? Bool) == true
                let rev = ((parsed?["result"] as? [String: Any])?["revision"] as? Int) ?? 0
                let errMsg = (parsed?["error"] as? String) ?? ""
                DispatchQueue.main.async {
                    guard let self,
                          self.verifyBootstrappedDocument(
                              incomingSessionId: ticket.sessionId,
                              incomingDocToken: docToken
                          ) != nil else {
                        replyHandler(nil, "GAMEWARS_SESSION_EXPIRED")
                        return
                    }
                    replyHandler([
                        "protocol": "gamewars-bridge-v1",
                        "sessionId": ticket.sessionId,
                        "type": "gamewars:save:ack",
                        "reqId": reqId,
                        "ok": ok,
                        "revision": rev,
                        "error": errMsg
                    ], nil)
                }
            }

        case "gamewars:load":
            guard let reqId = body["reqId"] as? String, !reqId.isEmpty else {
                replyHandler(nil, "MISSING_REQ_ID")
                return
            }
            let slot = String(((body["slot"] as? String) ?? "progress").prefix(64))
            vfsQueue.async { [weak self, core] in
                let raw = core.loadSessionSlotRaw(sessionId: ticket.sessionId, slot: slot)
                let parsed = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
                let ok = (parsed?["ok"] as? Bool) == true
                let rec = parsed?["result"] as? [String: Any]
                let errMsg = (parsed?["error"] as? String) ?? ""
                DispatchQueue.main.async {
                    guard let self,
                          self.verifyBootstrappedDocument(
                              incomingSessionId: ticket.sessionId,
                              incomingDocToken: docToken
                          ) != nil else {
                        replyHandler(nil, "GAMEWARS_SESSION_EXPIRED")
                        return
                    }
                    replyHandler([
                        "protocol": "gamewars-bridge-v1",
                        "sessionId": ticket.sessionId,
                        "type": "gamewars:load:ack",
                        "reqId": reqId,
                        "ok": ok,
                        "slot": slot,
                        "revision": (rec?["revision"] as? Int) ?? 0,
                        "data": rec?["data"] ?? NSNull(),
                        "error": errMsg
                    ], nil)
                }
            }

        case "gamewars:delete-save":
            guard let reqId = body["reqId"] as? String, !reqId.isEmpty else {
                replyHandler(nil, "MISSING_REQ_ID")
                return
            }
            let slot = String(((body["slot"] as? String) ?? "progress").prefix(64))
            vfsQueue.async { [weak self, core] in
                let raw = core.deleteSessionSlotRaw(sessionId: ticket.sessionId, slot: slot)
                let parsed = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
                let ok = (parsed?["ok"] as? Bool) == true
                let deleted = ((parsed?["result"] as? [String: Any])?["deleted"] as? Bool) == true
                let errMsg = (parsed?["error"] as? String) ?? ""
                DispatchQueue.main.async {
                    guard let self,
                          self.verifyBootstrappedDocument(
                              incomingSessionId: ticket.sessionId,
                              incomingDocToken: docToken
                          ) != nil else {
                        replyHandler(nil, "GAMEWARS_SESSION_EXPIRED")
                        return
                    }
                    replyHandler([
                        "protocol": "gamewars-bridge-v1",
                        "sessionId": ticket.sessionId,
                        "type": "gamewars:delete-save:ack",
                        "reqId": reqId,
                        "ok": ok,
                        "slot": slot,
                        "deleted": deleted,
                        "error": errMsg
                    ], nil)
                }
            }

        case "gamewars:list-saves":
            guard let reqId = body["reqId"] as? String, !reqId.isEmpty else {
                replyHandler(nil, "MISSING_REQ_ID")
                return
            }
            vfsQueue.async { [weak self, core] in
                let raw = core.listSessionSavesRaw(sessionId: ticket.sessionId)
                let parsed = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
                let ok = (parsed?["ok"] as? Bool) == true
                let rows = (parsed?["result"] as? [[String: Any]]) ?? []
                let items: [[String: Any]] = rows.map { row in
                    [
                        "slot": (row["slot"] as? String) ?? "",
                        "revision": (row["revision"] as? Int) ?? 0,
                        "updatedAt": (row["updatedAtMs"] as? Int64) ?? 0
                    ]
                }
                let errMsg = (parsed?["error"] as? String) ?? ""
                DispatchQueue.main.async {
                    guard let self,
                          self.verifyBootstrappedDocument(
                              incomingSessionId: ticket.sessionId,
                              incomingDocToken: docToken
                          ) != nil else {
                        replyHandler(nil, "GAMEWARS_SESSION_EXPIRED")
                        return
                    }
                    replyHandler([
                        "protocol": "gamewars-bridge-v1",
                        "sessionId": ticket.sessionId,
                        "type": "gamewars:list-saves:ack",
                        "reqId": reqId,
                        "ok": ok,
                        "items": items,
                        "error": errMsg
                    ], nil)
                }
            }

        default:
            replyHandler(nil, "GAMEWARS_UNSUPPORTED_MESSAGE")
        }
    }
}
