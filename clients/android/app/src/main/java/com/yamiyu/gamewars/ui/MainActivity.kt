package com.yamiyu.gamewars.ui

import android.content.Intent
import android.os.Bundle
import android.view.KeyEvent
import android.view.ViewGroup
import android.view.Window
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.PlayerView
import com.yamiyu.gamewars.core.AndroidFeedUiState
import com.yamiyu.gamewars.core.GameWarsAndroidViewModel

class MainActivity : ComponentActivity() {
    private val vm: GameWarsAndroidViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(android.graphics.Color.BLACK),
        )
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) {
            intent?.data?.let { vm.handleOAuthCallback(it) }
        }
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    primary = TikTokRose,
                    background = TikTokBlack,
                    surface = DarkSheetBg,
                ),
            ) {
                GameWarsAdaptiveAndroidApp(vm, window)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        intent.data?.let { vm.handleOAuthCallback(it) }
    }

    // 蓝牙手柄 / 物理键盘捷径严格限定在「首页」Tab (tab == 0) 且非开玩态时触发
    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (vm.selectedTab.value == 0 && !vm.uiState.value.isPlaying) {
            when (keyCode) {
                KeyEvent.KEYCODE_DPAD_DOWN -> { vm.swipeGame(1); return true }
                KeyEvent.KEYCODE_DPAD_UP -> { vm.swipeGame(-1); return true }
                KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_BUTTON_L1 -> { vm.swipeClip(-1); return true }
                KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_BUTTON_R1 -> { vm.swipeClip(1); return true }
                KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_ENTER -> { vm.enterPlay(false); return true }
            }
        }
        return super.onKeyDown(keyCode, event)
    }
}

@Composable
private fun GameWarsAdaptiveAndroidApp(vm: GameWarsAndroidViewModel, window: Window) {
    val state by vm.uiState.collectAsState()
    val config = LocalConfiguration.current
    // 仅宽屏横置平板（>= 840dp 且横屏）启用平板侧轨；所有纵向手机与竖屏设备一律采用抖音 Lite 全屏流 + 五栏底栏
    val isLandscapeTablet = config.screenWidthDp >= 840 && config.screenWidthDp > config.screenHeightDp
    var savedTab by rememberSaveable { mutableIntStateOf(0) }
    var capsuleExpanded by rememberSaveable { mutableStateOf(false) }
    var clearFeedRequested by rememberSaveable { mutableStateOf(false) }
    val clearFeed = savedTab == 0 && state.canPlay && !state.isPlaying && clearFeedRequested
    val showBrowseChrome = !state.isPlaying && !clearFeed

    if (clearFeed) {
        HideFeedSystemBars(window)
    }

    LaunchedEffect(savedTab) {
        vm.selectTab(savedTab)
    }
    LaunchedEffect(state.canPlay) {
        if (!state.canPlay) clearFeedRequested = false
    }

    BackHandler(enabled = state.isPlaying) {
        if (!capsuleExpanded) {
            capsuleExpanded = true
        } else {
            capsuleExpanded = false
            vm.exitPlayToFeed()
        }
    }
    BackHandler(enabled = clearFeed) {
        clearFeedRequested = false
    }

    val renderTabPage: @Composable () -> Unit = {
        when (savedTab) {
            0 -> TwoStateAndroidStage(
                vm = vm,
                state = state,
                capsuleExpanded = capsuleExpanded,
                clearFeed = clearFeed,
                onCollapseCapsule = { capsuleExpanded = false },
                onToggleCapsule = { capsuleExpanded = !capsuleExpanded },
                onOpenSearch = { savedTab = 1 },
                onEnterClearFeed = { clearFeedRequested = true },
                onExitClearFeed = { clearFeedRequested = false },
            )
            1 -> DiscoverGamesScreen(
                state = state,
                onJumpAndWatch = { publicationId ->
                    if (vm.jumpToGame(publicationId)) savedTab = 0
                },
                onJumpAndPlay = { publicationId ->
                    if (vm.jumpToGame(publicationId)) {
                        savedTab = 0
                        vm.enterPlay(false, publicationId)
                    }
                },
            )
            2 -> ArcadeVaultScreen(
                vm = vm,
                state = state,
                onQuickPlayGame = { publicationId ->
                    if (vm.jumpToGame(publicationId)) {
                        savedTab = 0
                        vm.enterPlay(false, publicationId)
                    }
                },
            )
            else -> ProfileAccountScreen(vm = vm, state = state)
        }
    }

    if (isLandscapeTablet) {
        Row(modifier = Modifier.fillMaxSize().background(TikTokBlack)) {
            if (showBrowseChrome) {
                NavigationRail(containerColor = DarkPageBg) {
                    NavigationRailItem(selected = savedTab == 0, onClick = { savedTab = 0 }, icon = { HomeNavIcon(savedTab == 0) }, label = { Text("首页") })
                    NavigationRailItem(selected = savedTab == 1, onClick = { savedTab = 1 }, icon = { CompassNavIcon(savedTab == 1) }, label = { Text("发现") })
                    NavigationRailItem(selected = savedTab == 2, onClick = { savedTab = 2 }, icon = { VaultNavIcon(savedTab == 2) }, label = { Text("游廊") })
                    NavigationRailItem(selected = savedTab == 3, onClick = { savedTab = 3 }, icon = { ProfileNavIcon(savedTab == 3) }, label = { Text("主页") })
                }
            }
            Box(modifier = Modifier.weight(1f).fillMaxHeight()) {
                renderTabPage()
            }
            if (showBrowseChrome && savedTab == 0) {
                Column(
                    modifier = Modifier.width(260.dp).fillMaxHeight().background(DarkPageBg).padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text("GameWars · 平板游廊", color = Color.White, fontWeight = FontWeight.Bold)
                    Text(state.banner, color = SecondaryGray, style = MaterialTheme.typography.bodySmall)
                    OutlinedButton(onClick = { vm.swipeGame(-1) }, enabled = state.canPlay, modifier = Modifier.fillMaxWidth()) { Text("↑ 上一款", maxLines = 1) }
                    OutlinedButton(onClick = { vm.swipeGame(1) }, enabled = state.canPlay, modifier = Modifier.fillMaxWidth()) { Text("↓ 下一款", maxLines = 1) }
                    Button(
                        onClick = { vm.enterPlay(false, state.publicationId) },
                        enabled = state.canPlay,
                        colors = ButtonDefaults.buttonColors(containerColor = TikTokRose, contentColor = Color.White),
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text("▶ 秒玩此爽点", fontWeight = FontWeight.Bold, maxLines = 1) }
                }
            }
        }
    } else {
        Column(modifier = Modifier.fillMaxSize().background(TikTokBlack)) {
            Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                renderTabPage()
            }
            if (showBrowseChrome) {
                DouyinLiteBottomBar(
                    selectedTab = savedTab,
                    canPlay = state.canPlay,
                    onSelectTab = { savedTab = it },
                    onCenterInstantPlay = {
                        if (savedTab != 0) savedTab = 0
                        capsuleExpanded = false
                        vm.enterPlay(false, state.publicationId)
                    },
                )
            }
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun TwoStateAndroidStage(
    vm: GameWarsAndroidViewModel,
    state: AndroidFeedUiState,
    capsuleExpanded: Boolean,
    clearFeed: Boolean,
    onCollapseCapsule: () -> Unit,
    onToggleCapsule: () -> Unit,
    onOpenSearch: () -> Unit,
    onEnterClearFeed: () -> Unit,
    onExitClearFeed: () -> Unit,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var isForeground by remember { mutableStateOf(true) }

    val exoPlayer = remember {
        ExoPlayer.Builder(context).build().apply {
            repeatMode = Player.REPEAT_MODE_ONE
            volume = 0f
        }
    }

    DisposableEffect(lifecycleOwner, exoPlayer) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_STOP -> {
                    isForeground = false
                    exoPlayer.stop()
                    exoPlayer.clearMediaItems()
                    vm.webPool.sendLifecycle("pause")
                }
                Lifecycle.Event.ON_START -> {
                    isForeground = true
                    if (vm.uiState.value.isPlaying) {
                        vm.webPool.sendLifecycle("resume")
                    }
                }
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            exoPlayer.release()
        }
    }

    LaunchedEffect(state.playableClipUri, state.isPlaying, state.firstFrameReady, isForeground) {
        if (!isForeground) return@LaunchedEffect
        if (state.isPlaying) {
            exoPlayer.pause()
            if (state.firstFrameReady) {
                exoPlayer.stop()
                exoPlayer.clearMediaItems()
            }
        } else if (
            state.playableClipUri.startsWith("http://") ||
            state.playableClipUri.startsWith("https://") ||
            state.playableClipUri.startsWith("asset:///samples/")
        ) {
            exoPlayer.setMediaItem(MediaItem.fromUri(state.playableClipUri))
            exoPlayer.prepare()
            exoPlayer.playWhenReady = !state.videoPausedByTap
        } else {
            exoPlayer.stop()
            exoPlayer.clearMediaItems()
        }
    }

    LaunchedEffect(state.videoPausedByTap, state.isPlaying) {
        if (!state.isPlaying) {
            exoPlayer.playWhenReady = !state.videoPausedByTap
        }
    }

    Box(modifier = Modifier.fillMaxSize().background(TikTokBlack)) {
        // 开玩态 WebView 保持安全区内边距，确保游戏内 HUD 与触控键不与系统状态栏/手势条冲突
        if (state.isPlaying) {
            val pooledWebView = vm.webPool.webView
            if (pooledWebView != null) {
                key(pooledWebView) {
                    AndroidView(
                        factory = {
                            (pooledWebView.parent as? ViewGroup)?.removeView(pooledWebView)
                            pooledWebView
                        },
                        modifier = Modifier
                            .fillMaxSize()
                            .statusBarsPadding()
                            .navigationBarsPadding(),
                    )
                }
            }
        }

        // 短片流态穿透顶部状态栏直达屏幕顶边；竖屏 9:16 游戏采用 ZOOM 全屏无黑边铺满，横屏 16:9 保持 FIT 完整呈现战场
        if (state.canPlay && (!state.isPlaying || !state.firstFrameReady)) {
            val targetResizeMode = if (state.orientation == "portrait") {
                AspectRatioFrameLayout.RESIZE_MODE_ZOOM
            } else {
                AspectRatioFrameLayout.RESIZE_MODE_FIT
            }
            AndroidView(
                factory = { ctx ->
                    PlayerView(ctx).apply {
                        useController = false
                        resizeMode = targetResizeMode
                        player = exoPlayer
                    }
                },
                onRelease = { it.player = null },
                update = { view ->
                    if (view.resizeMode != targetResizeMode) {
                        view.resizeMode = targetResizeMode
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }

        if (state.isPlaying) {
            FloatingPlayCapsule(
                vm = vm,
                capsuleExpanded = capsuleExpanded,
                onCollapseCapsule = onCollapseCapsule,
                onToggleCapsule = onToggleCapsule,
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .statusBarsPadding()
                    .padding(start = 10.dp, top = 8.dp),
            )
        } else if (!state.canPlay) {
            CatalogEmptyState(state, onRetry = vm::syncRemoteFeed)
        } else {
            FeedGestureLayer(
                vm = vm,
                gameId = state.gameId,
                clearFeed = clearFeed,
                onExitClearFeed = onExitClearFeed,
            ) {
                if (clearFeed) {
                    ClearFeedActions(
                        onExitClearFeed = onExitClearFeed,
                        onPlay = { vm.enterPlay(false, state.publicationId) },
                    )
                } else {
                    DouyinLiteFeedOverlay(
                        vm = vm,
                        state = state,
                        onOpenSearch = onOpenSearch,
                        onEnterClearFeed = onEnterClearFeed,
                    )
                }
            }
        }
    }
}
