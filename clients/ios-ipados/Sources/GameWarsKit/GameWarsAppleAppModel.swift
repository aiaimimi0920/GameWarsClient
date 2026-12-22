import AuthenticationServices
import AVFoundation
import Combine
import CryptoKit
import GameController
import SwiftUI
import WebKit

/// 统一驱动 ① iPhone 竖屏单列沉浸流 与 ③ iPadOS 主舞台+窄控制轨布局（纯粹玩游戏定位）。
@MainActor
public final class GameWarsAppleAppModel: NSObject, ObservableObject, ASWebAuthenticationPresentationContextProviding {
    @Published public private(set) var status: GameWarsEngineStatus
    @Published public var bannerMessage: String = "上下滑换游戏，点秒玩第 1 秒带装备开打"
    @Published public var capsuleExpanded: Bool = false
    @Published public var connectedGamepadName: String?
    @Published public var showReportSheet: Bool = false

    public let core: GameWarsCoreSession
    public let webRuntime: GameWarsWebRuntime
    public let videoPlayer = AVPlayer()

    private var loopObserver: NSObjectProtocol?
    private var padConnectObserver: NSObjectProtocol?
    private var padDisconnectObserver: NSObjectProtocol?
    private var bootWatchdogTask: Task<Void, Never>?
    private var videoLoadTask: Task<Void, Never>?
    private var prewarmTask: Task<Void, Never>?
    private var authSession: ASWebAuthenticationSession?
    private var currentVideoUrl: URL?

    public override init() {
        let session = GameWarsCoreSession()
        let runtime = GameWarsWebRuntime(core: session)
        self.core = session
        self.webRuntime = runtime
        self.status = (try? session.status()) ?? GameWarsEngineStatus(
            apiOrigin: "https://gamewars.aiaimimi.com",
            platform: "ios",
            authenticatedPrincipal: nil,
            saveNamespace: "guest",
            playModeIoLocked: false,
            cache: GameWarsCacheStats(
                quotaBytes: GameWarsCoreSession.mobileDefaultQuotaBytes,
                usedBytes: 0,
                blobCount: 0,
                pinnedBlobCount: 0,
                permanentSaveCount: 0
            ),
            feed: GameWarsFeedSnapshot(
                totalGames: 0,
                gameIndex: 0,
                clipIndex: 0,
                stage: GameWarsStageState(
                    type: "feedClip",
                    sessionId: nil,
                    generation: nil,
                    mode: nil,
                    sliceId: nil,
                    presetPath: nil,
                    firstFrameReady: nil,
                    capsuleExpanded: nil
                ),
                videoDecoderActive: false,
                currentGame: nil,
                currentClip: nil,
                activeTicket: nil
            )
        )
        super.init()

        videoPlayer.isMuted = true
        bindRuntimeCallbacks()
        observeHardwareGamepads()
    }

    deinit {
        bootWatchdogTask?.cancel()
        videoLoadTask?.cancel()
        prewarmTask?.cancel()
        if let obs = loopObserver { NotificationCenter.default.removeObserver(obs) }
        if let obs = padConnectObserver { NotificationCenter.default.removeObserver(obs) }
        if let obs = padDisconnectObserver { NotificationCenter.default.removeObserver(obs) }
    }

    private func bindRuntimeCallbacks() {
        webRuntime.onFirstFrameReady = { [weak self] sessionId in
            guard let self, self.status.feed.activeTicket?.sessionId == sessionId else { return }
            guard let snap = try? self.core.markSessionReady(sessionId: sessionId),
                  snap.stage.isReady,
                  snap.stage.sessionId == sessionId else { return }
            self.bootWatchdogTask?.cancel()
            self.releaseVideoDecoder()
            self.refreshStatus()
            self.bannerMessage = "首帧已就绪（0 黑屏切换，后台预下载已熔断）"
        }
        webRuntime.onBootFailed = { [weak self] sessionId, reason in
            guard let self, self.status.feed.activeTicket?.sessionId == sessionId else { return }
            self.bootWatchdogTask?.cancel()
            self.webRuntime.teardownActiveGame()
            _ = try? self.core.exitPlaySession(sessionId: sessionId)
            self.refreshStatus()
            self.bannerMessage = "游戏启动未完成（已退回短片流）：\(reason)"
        }
        webRuntime.onRendererTerminated = { [weak self] crashedSessionId in
            guard let self else { return }
            if let sid = crashedSessionId, !sid.isEmpty {
                if self.status.feed.activeTicket?.sessionId == sid {
                    self.bootWatchdogTask?.cancel()
                }
                _ = try? self.core.exitPlaySession(sessionId: sid)
                self.refreshStatus()
                self.bannerMessage = "WebGL 渲染进程已自动回收，可重新点击秒玩"
            }
        }
    }

    private func observeHardwareGamepads() {
        padConnectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidConnect,
            object: nil,
            queue: .main
        ) { [weak self] note in
            guard let pad = note.object as? GCController else { return }
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.connectedGamepadName = pad.vendorName ?? "MFi / Bluetooth 手柄"
                pad.extendedGamepad?.buttonA.pressedChangedHandler = { [weak self] _, _, pressed in
                    guard pressed else { return }
                    Task { @MainActor [weak self] in
                        if let self, !self.status.feed.stage.isPlaying {
                            self.startPlay(fullCampaign: false)
                        }
                    }
                }
                pad.extendedGamepad?.dpad.down.pressedChangedHandler = { [weak self] _, _, pressed in
                    guard pressed else { return }
                    Task { @MainActor [weak self] in
                        if let self, !self.status.feed.stage.isPlaying { self.swipeGame(1) }
                    }
                }
                pad.extendedGamepad?.dpad.up.pressedChangedHandler = { [weak self] _, _, pressed in
                    guard pressed else { return }
                    Task { @MainActor [weak self] in
                        if let self, !self.status.feed.stage.isPlaying { self.swipeGame(-1) }
                    }
                }
            }
        }
        padDisconnectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidDisconnect,
            object: nil,
            queue: .main
        ) { [weak self] note in
            if let pad = note.object as? GCController {
                pad.extendedGamepad?.buttonA.pressedChangedHandler = nil
                pad.extendedGamepad?.dpad.down.pressedChangedHandler = nil
                pad.extendedGamepad?.dpad.up.pressedChangedHandler = nil
            }
            Task { @MainActor [weak self] in
                self?.connectedGamepadName = GCController.controllers().first?.vendorName
            }
        }
    }

    public func releaseVideoDecoder() {
        videoLoadTask?.cancel()
        videoLoadTask = nil
        videoPlayer.pause()
        if let obs = loopObserver {
            NotificationCenter.default.removeObserver(obs)
            loopObserver = nil
        }
        videoPlayer.replaceCurrentItem(with: nil)
        currentVideoUrl = nil
    }

    public func handleScenePhaseChange(_ phase: ScenePhase) {
        switch phase {
        case .background, .inactive:
            releaseVideoDecoder()
            if status.feed.stage.isPlaying {
                webRuntime.sendLifecycle(state: "pause")
            }
        case .active:
            if status.feed.stage.isPlaying {
                webRuntime.sendLifecycle(state: "resume")
            } else {
                syncVideoClipIfNeeded()
            }
        @unknown default:
            break
        }
    }

    public func refreshStatus() {
        if let next = try? core.status() {
            if !next.feed.stage.isPlaying && webRuntime.hasActiveMount {
                bootWatchdogTask?.cancel()
                webRuntime.teardownActiveGame()
            }
            self.status = next
            syncVideoClipIfNeeded()
        }
    }

    public func syncRemoteFeed() {
        bootWatchdogTask?.cancel()
        webRuntime.teardownActiveGame()
        bannerMessage = "正在同步 #games 分片游戏流…"
        Task.detached { [core] in
            do {
                _ = try core.syncFeed()
                await MainActor.run {
                    self.refreshStatus()
                    self.bannerMessage = "已同步最新爽点游戏流"
                }
            } catch {
                await MainActor.run {
                    self.bannerMessage = "同步失败：\(error.localizedDescription)"
                }
            }
        }
    }

    /// 后台非阻塞解析短片媒体地址：先命中已落盘临时缓存键，未命中时在后台线程读取 4 GiB 块仓并原子写入，绝不阻塞 `@MainActor`。
    nonisolated private static func resolvePlayableClipUrlOffMain(
        core: GameWarsCoreSession,
        publicationId: String,
        clipPath: String,
        clipUrl: String
    ) -> URL? {
        if clipUrl.hasPrefix("https://") || clipUrl.hasPrefix("http://") {
            return URL(string: clipUrl)
        }
        let keyDigest = SHA256.hash(data: Data("\(publicationId)\0\(clipPath)".utf8))
            .map { String(format: "%02x", $0) }
            .joined()
        let dst = FileManager.default.temporaryDirectory.appendingPathComponent("gamewars-clip-\(keyDigest).mp4")
        if FileManager.default.fileExists(atPath: dst.path) {
            return dst
        }
        if Task.isCancelled { return nil }
        let asset = core.resolveVfs(publicationId: publicationId, relativePath: clipPath, rangeHeader: nil)
        guard !Task.isCancelled, asset.status == 200, !asset.data.isEmpty else { return nil }
        guard (try? asset.data.write(to: dst, options: .atomic)) != nil else { return nil }
        return dst
    }

    private func applyResolvedVideoUrl(_ url: URL) {
        if currentVideoUrl != url {
            currentVideoUrl = url
            let item = AVPlayerItem(url: url)
            videoPlayer.replaceCurrentItem(with: item)
            if let obs = loopObserver { NotificationCenter.default.removeObserver(obs) }
            loopObserver = NotificationCenter.default.addObserver(
                forName: .AVPlayerItemDidPlayToEndTime,
                object: item,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.videoPlayer.seek(to: .zero)
                    self?.videoPlayer.play()
                }
            }
        }
        videoPlayer.play()
    }

    public func pauseFeedMediaForOffTab() {
        prewarmTask?.cancel()
        prewarmTask = nil
        videoLoadTask?.cancel()
        videoLoadTask = nil
        releaseVideoDecoder()
        if status.feed.stage.isPlaying {
            webRuntime.sendLifecycle("pause")
        }
    }

    public func resumeFeedMediaForTab() {
        if status.feed.stage.isPlaying {
            webRuntime.sendLifecycle("resume")
        } else {
            syncVideoClipIfNeeded()
        }
    }

    private func scheduleCurrentCardPrewarm() {
        prewarmTask?.cancel()
        guard !status.feed.stage.isPlaying,
              status.feed.currentGame != nil else {
            prewarmTask = nil
            return
        }
        prewarmTask = Task.detached(priority: .utility) { [core] in
            // 信息流卡片停留期间排空当前卡片全部 P1 首跳预热文件（含 presetPath 与 preloadFiles）；进入开玩态或切卡自动取消。
            for _ in 0..<8 {
                if Task.isCancelled { break }
                let warmed = core.prewarmStep(maxFiles: 8)
                if warmed <= 0 { break }
            }
        }
    }

    private func syncVideoClipIfNeeded() {
        guard !status.feed.stage.isPlaying,
              let game = status.feed.currentGame,
              let clip = status.feed.currentClip else {
            prewarmTask?.cancel()
            prewarmTask = nil
            videoLoadTask?.cancel()
            videoLoadTask = nil
            return
        }
        scheduleCurrentCardPrewarm()
        if clip.clipUrl.hasPrefix("https://") || clip.clipUrl.hasPrefix("http://"),
           let directUrl = URL(string: clip.clipUrl) {
            videoLoadTask?.cancel()
            videoLoadTask = nil
            applyResolvedVideoUrl(directUrl)
            return
        }
        let expectedPubId = game.publicationId
        let expectedClipPath = clip.clipPath
        let clipUrl = clip.clipUrl
        videoLoadTask?.cancel()
        videoLoadTask = Task.detached(priority: .userInitiated) { [weak self, core] in
            guard let resolved = Self.resolvePlayableClipUrlOffMain(
                core: core,
                publicationId: expectedPubId,
                clipPath: expectedClipPath,
                clipUrl: clipUrl
            ), !Task.isCancelled else {
                return
            }
            await MainActor.run {
                guard let self,
                      !Task.isCancelled,
                      !self.status.feed.stage.isPlaying,
                      self.status.feed.currentGame?.publicationId == expectedPubId,
                      self.status.feed.currentClip?.clipPath == expectedClipPath else {
                    return
                }
                self.applyResolvedVideoUrl(resolved)
            }
        }
    }

    public func swipeGame(_ delta: Int32) {
        bootWatchdogTask?.cancel()
        webRuntime.teardownActiveGame()
        _ = try? core.swipeGame(delta: delta)
        refreshStatus()
    }

    public func swipeClip(_ delta: Int32) {
        guard !status.feed.stage.isPlaying else { return }
        _ = try? core.swipeClip(delta: delta)
        refreshStatus()
    }

    public func startPlay(fullCampaign: Bool) {
        guard let snap = try? core.enterPlay(fullCampaign: fullCampaign),
              let ticket = snap.activeTicket else { return }
        bootWatchdogTask?.cancel()
        prewarmTask?.cancel()
        prewarmTask = nil
        videoLoadTask?.cancel()
        // 进入开玩态立即暂停视频播放，首帧 ready 后彻底卸载解码器缓冲
        videoPlayer.pause()
        capsuleExpanded = false
        webRuntime.mountGame(ticket: ticket)
        refreshStatus()

        let expectedSession = ticket.sessionId
        bootWatchdogTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 6_000_000_000)
            guard !Task.isCancelled,
                  let self,
                  self.status.feed.activeTicket?.sessionId == expectedSession,
                  !self.status.feed.stage.isReady else { return }
            self.webRuntime.teardownActiveGame()
            _ = try? self.core.exitPlaySession(sessionId: expectedSession)
            self.refreshStatus()
            self.bannerMessage = "首帧响应超时，已自动退回短片流"
        }
    }

    public func exitPlayToFeed() {
        bootWatchdogTask?.cancel()
        webRuntime.teardownActiveGame()
        _ = try? core.exitPlay()
        refreshStatus()
        bannerMessage = "已退回短片流并释放 WebGL 画布"
    }

    public func hideCurrentPublicationLocally() {
        guard let pubId = status.feed.currentGame?.publicationId else { return }
        bootWatchdogTask?.cancel()
        webRuntime.teardownActiveGame()
        _ = try? core.evictPublication(pubId)
        refreshStatus()
        bannerMessage = "已从本地推荐流屏蔽该版本（线上举报接口待独立接入）"
    }

    public func clearBlobCache() {
        Task.detached(priority: .utility) { [weak self, core] in
            let removed = core.clearEvictableCache()
            await MainActor.run {
                guard let self else { return }
                self.refreshStatus()
                self.bannerMessage = "已回收 \(max(0, removed)) 个冷游戏块，账户永久存档 100% 保留"
            }
        }
    }

    public func signOut() {
        bootWatchdogTask?.cancel()
        webRuntime.teardownActiveGame()
        try? core.clearSession()
        refreshStatus()
        bannerMessage = "已退出登录并切回独立本地访客存档仓"
    }

    public func beginNAccountSignIn() {
        guard let pkce = try? core.startPkce(),
              let url = URL(string: pkce.authorizeUrl) else {
            bannerMessage = "创建 PKCE 登录挑战失败"
            return
        }
        let session = ASWebAuthenticationSession(url: url, callbackURLScheme: "gamewars") { [weak self] callbackURL, err in
            guard let self else { return }
            guard let cb = callbackURL, err == nil else {
                Task { @MainActor in self.bannerMessage = "登录已取消" }
                return
            }
            let cbString = cb.absoluteString
            Task.detached { [core = self.core] in
                do {
                    let principal = try core.completeOAuthCallback(callbackUrl: cbString)
                    await MainActor.run {
                        self.refreshStatus()
                        self.bannerMessage = "已绑定 NAccount 云存档身份：\(principal)"
                    }
                } catch {
                    await MainActor.run {
                        self.bannerMessage = "OAuth2 回调核验失败：\(error.localizedDescription)"
                    }
                }
            }
        }
        session.presentationContextProvider = self
        session.prefersEphemeralWebBrowserSession = false
        self.authSession = session
        session.start()
    }

    public func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
            .first { $0.isKeyWindow } ?? ASPresentationAnchor()
    }
}
