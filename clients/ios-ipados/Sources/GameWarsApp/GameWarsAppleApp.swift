import AVKit
import SwiftUI
import GameWarsKit
import WebKit

private let tikTokRose = Color(red: 0.996, green: 0.173, blue: 0.333)
private let tikTokCyan = Color(red: 0.145, green: 0.957, blue: 0.933)
private let tikTokGold = Color(red: 0.980, green: 0.808, blue: 0.082)

struct PooledWebViewRepresentable: UIViewRepresentable {
    let webView: WKWebView
    func makeUIView(context: Context) -> WKWebView { webView }
    func updateUIView(_ uiView: WKWebView, context: Context) {}
}

/// 抖音 Lite 风格两态舞台：无框穿透全屏短片流（顶栏关注/推荐+搜索、右侧纵向互动轨、左下小游戏秒玩锚点+@标题+话题标签）↔ 原地开玩态
struct TwoStateStageView: View {
    @ObservedObject var model: GameWarsAppleAppModel
    var onOpenDiscover: () -> Void = {}

    @State private var topChannel: String = "recommend"
    @State private var showSliceSheet: Bool = false
    @State private var likedIds: Set<String> = []
    @State private var followedIds: Set<String> = []
    @State private var bookmarkedIds: Set<String> = []

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            if model.status.feed.videoDecoderActive {
                VideoPlayer(player: model.videoPlayer)
                    .disabled(true)
                    .ignoresSafeArea()
            }

            if model.status.feed.stage.isPlaying {
                PooledWebViewRepresentable(webView: model.webRuntime.sharedWebView)
                    .opacity(model.status.feed.stage.isReady ? 1 : 0.01)

                VStack {
                    HStack(spacing: 6) {
                        Button("‹ 返回流") {
                            model.capsuleExpanded = false
                            model.exitPlayToFeed()
                        }
                        .font(.caption.bold())
                        .foregroundColor(.white)

                        if model.capsuleExpanded {
                            Divider().frame(height: 12)
                            Button("下一款 ↓") { model.swipeGame(1) }
                                .font(.caption.bold())
                                .foregroundColor(tikTokCyan)
                            Button("完整版") { model.startPlay(fullCampaign: true) }
                                .font(.caption.bold())
                                .foregroundColor(.white)
                            Button("屏蔽") { model.showReportSheet = true }
                                .font(.caption)
                                .foregroundColor(tikTokRose)
                        }
                        Button(model.capsuleExpanded ? "✕" : "⋯") {
                            model.capsuleExpanded.toggle()
                        }
                        .font(.caption)
                        .foregroundColor(.white.opacity(0.8))
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(Color.black.opacity(0.74))
                    .clipShape(Capsule())
                    .overlay(Capsule().stroke(Color.white.opacity(0.22), lineWidth: 0.8))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.leading, 10)
                    .padding(.top, 6)
                    Spacer()
                }
            } else if let game = model.status.feed.currentGame, let clip = model.status.feed.currentClip {
                ZStack {
                    // 顶部与底部轻量渐变遮罩（无厚重卡片遮挡）
                    VStack {
                        LinearGradient(colors: [.black.opacity(0.55), .clear], startPoint: .top, endPoint: .bottom)
                            .frame(height: 96)
                        Spacer()
                        LinearGradient(colors: [.clear, .black.opacity(0.78)], startPoint: .top, endPoint: .bottom)
                            .frame(height: 196)
                    }
                    .ignoresSafeArea()

                    // 1. 顶部居中「关注 | 推荐」+ 右侧放大镜搜索
                    VStack {
                        ZStack {
                            HStack(spacing: 24) {
                                channelTab("关注", id: "following")
                                channelTab("推荐", id: "recommend")
                            }
                            HStack {
                                Spacer()
                                Button(action: onOpenDiscover) {
                                    Image(systemName: "magnifyingglass")
                                        .font(.system(size: 19, weight: .semibold))
                                        .foregroundColor(.white)
                                }
                            }
                        }
                        .padding(.horizontal, 16)
                        .padding(.top, 8)
                        Spacer()
                    }

                    // 2. 右侧纵向互动轨 + 左下无框信息与小游戏秒玩锚点
                    VStack {
                        Spacer()
                        HStack(alignment: .bottom, spacing: 12) {
                            VStack(alignment: .leading, spacing: 8) {
                                HStack(spacing: 8) {
                                    Button(action: { model.startPlay(fullCampaign: false) }) {
                                        HStack(spacing: 6) {
                                            Image(systemName: "play.fill")
                                                .font(.system(size: 10, weight: .bold))
                                                .padding(4)
                                                .background(tikTokRose)
                                                .foregroundColor(.white)
                                                .cornerRadius(4)
                                            Text("秒玩 · \(clip.title)")
                                                .font(.caption.bold())
                                                .foregroundColor(.white)
                                                .lineLimit(1)
                                            Image(systemName: "chevron.right")
                                                .font(.caption2.bold())
                                                .foregroundColor(tikTokCyan)
                                        }
                                        .padding(.horizontal, 9)
                                        .padding(.vertical, 6)
                                        .background(Color.black.opacity(0.72))
                                        .cornerRadius(7)
                                    }

                                    Button("选段 \(model.status.feed.clipIndex + 1)/\(max(1, game.clips.count))") {
                                        showSliceSheet = true
                                    }
                                    .font(.caption2.weight(.medium))
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 6)
                                    .background(Color.black.opacity(0.55))
                                    .foregroundColor(.white)
                                    .cornerRadius(7)
                                }

                                Text("@\(game.title)")
                                    .font(.headline.bold())
                                    .foregroundColor(.white)
                                    .lineLimit(1)

                                let tagsText = (clip.loadoutTags ?? []).map { "#\($0)" }.joined(separator: " ")
                                Text(tagsText.isEmpty ? game.summary : "\(game.summary) \(tagsText)")
                                    .font(.footnote)
                                    .foregroundColor(.white.opacity(0.92))
                                    .lineLimit(2)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)

                            VStack(spacing: 16) {
                                Button(action: { toggleSet(&followedIds, game.gameId) }) {
                                    ZStack(alignment: .bottom) {
                                        Circle()
                                            .fill(Color.white.opacity(0.18))
                                            .frame(width: 44, height: 44)
                                            .overlay(Text(String(game.title.prefix(1))).font(.headline.bold()).foregroundColor(.white))
                                            .overlay(Circle().stroke(Color.white, lineWidth: 1.5))
                                        Circle()
                                            .fill(followedIds.contains(game.gameId) ? Color.gray : tikTokRose)
                                            .frame(width: 18, height: 18)
                                            .overlay(Text(followedIds.contains(game.gameId) ? "✓" : "+").font(.caption2.bold()).foregroundColor(.white))
                                            .offset(y: 7)
                                    }
                                }
                                .padding(.bottom, 6)

                                railButton(
                                    icon: "heart.fill",
                                    tint: likedIds.contains(game.gameId) ? tikTokRose : .white,
                                    label: likedIds.contains(game.gameId) ? "10.5W+" : "10.5W"
                                ) { toggleSet(&likedIds, game.gameId) }

                                railButton(icon: "ellipsis.bubble.fill", tint: .white, label: "爽点 \(game.clips.count)") {
                                    showSliceSheet = true
                                }

                                railButton(
                                    icon: "bookmark.fill",
                                    tint: bookmarkedIds.contains(game.gameId) ? tikTokGold : .white,
                                    label: "收藏"
                                ) { toggleSet(&bookmarkedIds, game.gameId) }

                                railButton(icon: "arrowshape.turn.up.right.fill", tint: .white, label: "分享") {
                                    UIPasteboard.general.string = "【GameWars秒玩】\(game.title) · \(clip.title)"
                                }
                            }
                        }
                        .padding(.horizontal, 14)
                        .padding(.bottom, 12)
                    }
                }
                .contentShape(Rectangle())
                .onTapGesture(count: 2) { likedIds.insert(game.gameId) }
                .gesture(
                    DragGesture(minimumDistance: 42)
                        .onEnded { val in
                            let dx = val.translation.width
                            let dy = val.translation.height
                            if abs(dy) > abs(dx) {
                                model.swipeGame(dy < 0 ? 1 : -1)
                            } else {
                                model.swipeClip(dx < 0 ? 1 : -1)
                            }
                        }
                )
                .sheet(isPresented: $showSliceSheet) {
                    VStack(alignment: .leading, spacing: 12) {
                        Text("\(game.title) · 爽点分片选集").font(.headline)
                        ForEach(Array(game.clips.enumerated()), id: \.offset) { _, c in
                            HStack {
                                Text(c.kind == "overview" ? "[概览] \(c.title)" : "[爽点] \(c.title)")
                                    .font(.subheadline.bold())
                                Spacer()
                                if c.kind != "overview" {
                                    Button("秒玩") {
                                        showSliceSheet = false
                                        model.startPlay(fullCampaign: false)
                                    }
                                    .buttonStyle(.borderedProminent)
                                    .tint(tikTokRose)
                                }
                            }
                        }
                        Button("从头开启完整游戏") {
                            showSliceSheet = false
                            model.startPlay(fullCampaign: true)
                        }
                        .buttonStyle(.bordered)
                        Spacer()
                    }
                    .padding(20)
                    .presentationDetents([.medium])
                }
            } else {
                VStack(spacing: 14) {
                    Text(model.bannerMessage).foregroundColor(.white).multilineTextAlignment(.center).padding(.horizontal, 20)
                    Button("同步爽点游戏流") { model.syncRemoteFeed() }
                        .buttonStyle(.borderedProminent)
                        .tint(tikTokRose)
                }
            }
        }
        .sheet(isPresented: $model.showReportSheet) {
            VStack(spacing: 16) {
                Text("屏蔽不符爽点内容").font(.headline)
                Text("GameWars 严禁虚假爽点画面或无关诱导植入。当前可执行本地屏蔽并切至下一款。")
                    .font(.subheadline)
                    .foregroundColor(.secondary)
                Button("本地屏蔽此款并切去下一款") {
                    model.showReportSheet = false
                    model.hideCurrentPublicationLocally()
                }
                .buttonStyle(.borderedProminent)
            }
            .padding(24)
            .presentationDetents([.medium])
        }
    }

    private func channelTab(_ title: String, id: String) -> some View {
        Button(action: { topChannel = id }) {
            VStack(spacing: 4) {
                Text(title)
                    .font(.system(size: topChannel == id ? 17 : 16, weight: topChannel == id ? .bold : .semibold))
                    .foregroundColor(topChannel == id ? .white : .white.opacity(0.72))
                Rectangle()
                    .fill(topChannel == id ? Color.white : Color.clear)
                    .frame(width: 24, height: 2.5)
                    .cornerRadius(2)
            }
        }
    }

    private func railButton(icon: String, tint: Color, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(spacing: 3) {
                Image(systemName: icon).font(.system(size: 26)).foregroundColor(tint)
                Text(label).font(.caption2.bold()).foregroundColor(.white)
            }
        }
    }

    private func toggleSet(_ set: inout Set<String>, _ id: String) {
        if set.contains(id) { set.remove(id) } else { set.insert(id) }
    }
}

/// 自适应主壳：iPhone (`compact`) 采用抖音 Lite 52pt 五栏底栏；iPadOS (`regular`) 采用主舞台 + 右侧游廊控制轨。
public struct GameWarsAdaptiveRootView: View {
    @StateObject private var model = GameWarsAppleAppModel()
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.scenePhase) private var scenePhase
    @State private var compactTab: Int = 0
    @State private var regularSection: Int = 0

    public init() {}

    public var body: some View {
        GeometryReader { proxy in
            let useWideRail = (horizontalSizeClass == .regular) && (proxy.size.width >= 700)
            if useWideRail {
                HStack(spacing: 0) {
                    if regularSection == 0 {
                        TwoStateStageView(model: model)
                    } else {
                        ArcadeAndAccountDetailView(model: model, showAccount: true)
                    }
                    if !model.status.feed.stage.isPlaying {
                        VStack(alignment: .leading, spacing: 14) {
                            Text("GameWars · iPadOS 游廊").font(.headline)
                            Picker("视图", selection: $regularSection) {
                                Text("推荐流").tag(0)
                                Text("游廊与主页").tag(1)
                            }
                            .pickerStyle(.segmented)
                            Text(model.bannerMessage).font(.caption).foregroundColor(.secondary)
                            Divider()
                            Button("↑ 上一款游戏") { model.swipeGame(-1) }.buttonStyle(.bordered)
                            Button("↓ 下一款游戏") { model.swipeGame(1) }.buttonStyle(.bordered)
                            Button("▶ 秒玩此爽点") { model.startPlay(fullCampaign: false) }
                                .buttonStyle(.borderedProminent)
                                .tint(tikTokRose)
                            Spacer()
                        }
                        .padding(16)
                        .frame(width: 260)
                        .background(Color(UIColor.secondarySystemBackground))
                    }
                }
            } else {
                VStack(spacing: 0) {
                    Group {
                        switch compactTab {
                        case 0:
                            TwoStateStageView(model: model, onOpenDiscover: { compactTab = 1 })
                        case 1, 2:
                            ArcadeAndAccountDetailView(model: model, showAccount: false)
                        default:
                            ArcadeAndAccountDetailView(model: model, showAccount: true)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                    if !model.status.feed.stage.isPlaying {
                        douyinLiteFiveTabBar
                    }
                }
                .background(Color.black.ignoresSafeArea())
            }
        }
        .onAppear { model.syncRemoteFeed() }
        .onChange(of: compactTab) { nextTab in
            if nextTab == 0 {
                model.resumeFeedMediaForTab()
            } else {
                model.pauseFeedMediaForOffTab()
            }
        }
        .onChange(of: regularSection) { nextSection in
            if nextSection == 0 {
                model.resumeFeedMediaForTab()
            } else {
                model.pauseFeedMediaForOffTab()
            }
        }
        .onChange(of: scenePhase) { nextPhase in
            model.handleScenePhaseChange(nextPhase)
        }
    }

    private var douyinLiteFiveTabBar: some View {
        HStack {
            compactNavButton("首页", icon: "house.fill", index: 0)
            compactNavButton("发现", icon: "safari", index: 1)
            Button(action: {
                compactTab = 0
                model.startPlay(fullCampaign: false)
            }) {
                ZStack {
                    RoundedRectangle(cornerRadius: 8).fill(tikTokCyan).frame(width: 38, height: 28).offset(x: -3.5)
                    RoundedRectangle(cornerRadius: 8).fill(tikTokRose).frame(width: 38, height: 28).offset(x: 3.5)
                    RoundedRectangle(cornerRadius: 8).fill(Color.white).frame(width: 38, height: 28)
                        .overlay(Image(systemName: "play.fill").font(.system(size: 12, weight: .black)).foregroundColor(.black))
                }
            }
            .frame(maxWidth: .infinity)
            compactNavButton("游廊", icon: "tray.full", index: 2)
            compactNavButton("主页", icon: "person", index: 3)
        }
        .frame(height: 52)
        .background(Color.black)
    }

    private func compactNavButton(_ title: String, icon: String, index: Int) -> some View {
        Button(action: { compactTab = index }) {
            VStack(spacing: 2) {
                Image(systemName: icon).font(.system(size: 18))
                Text(title).font(.system(size: 10, weight: compactTab == index ? .bold : .medium))
            }
            .foregroundColor(compactTab == index ? .white : .gray)
            .frame(maxWidth: .infinity)
        }
    }
}

private struct ArcadeAndAccountDetailView: View {
    @ObservedObject var model: GameWarsAppleAppModel
    let showAccount: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(showAccount ? "主页 · 账号与云存档" : "游廊与发现")
                    .font(.title2.bold())
                    .foregroundColor(.white)
                Text("4GiB 已缓存块：\(model.status.cache.blobCount) · 独立永久存档槽：\(model.status.cache.permanentSaveCount)")
                    .foregroundColor(.gray)
                if showAccount {
                    Text("存档隔离分仓：\(model.status.saveNamespace)").font(.caption.monospaced()).foregroundColor(.gray)
                    if let principal = model.status.authenticatedPrincipal {
                        Text("已登录：\(principal)").foregroundColor(.white)
                        Button("退出当前账号") { model.signOut() }.buttonStyle(.bordered)
                    } else {
                        Button("登录 NAccount 同步跨端云存档") { model.beginNAccountSignIn() }
                            .buttonStyle(.borderedProminent)
                            .tint(tikTokRose)
                    }
                } else {
                    Button("▶ 立即秒玩当前爽点") { model.startPlay(fullCampaign: false) }
                        .buttonStyle(.borderedProminent)
                        .tint(tikTokRose)
                    Button("清理冷游戏块（永久保留存档）") { model.clearBlobCache() }.buttonStyle(.bordered)
                }
            }
            .padding(20)
        }
        .background(Color.black)
    }
}

@main
struct GameWarsAppleApp: App {
    var body: some Scene {
        WindowGroup {
            GameWarsAdaptiveRootView()
        }
    }
}
