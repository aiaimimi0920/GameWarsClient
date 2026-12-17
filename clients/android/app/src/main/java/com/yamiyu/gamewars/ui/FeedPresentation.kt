package com.yamiyu.gamewars.ui

import android.view.Window
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.yamiyu.gamewars.core.GameWarsAndroidViewModel
import com.yamiyu.gamewars.core.AndroidFeedUiState
import kotlinx.coroutines.delay
import kotlin.math.abs

@Composable
internal fun HideFeedSystemBars(window: Window) {
    DisposableEffect(window) {
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        val previousBehavior = controller.systemBarsBehavior
        val systemBars = WindowInsetsCompat.Type.systemBars()
        controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller.hide(systemBars)
        onDispose {
            controller.systemBarsBehavior = previousBehavior
            controller.show(systemBars)
        }
    }
}

@Composable
internal fun FeedGestureLayer(
    vm: GameWarsAndroidViewModel,
    gameId: String,
    clearFeed: Boolean,
    onExitClearFeed: () -> Unit,
    chrome: @Composable BoxScope.() -> Unit,
) {
    val swipeThresholdPx = with(LocalDensity.current) { 42.dp.toPx() }
    val exitClearFeed by rememberUpdatedState(onExitClearFeed)
    var showDoubleTapHeart by remember(gameId, clearFeed) { mutableStateOf(false) }
    LaunchedEffect(gameId, clearFeed, showDoubleTapHeart) {
        if (showDoubleTapHeart) {
            delay(650)
            showDoubleTapHeart = false
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .pointerInput(vm, swipeThresholdPx) {
                var drag = Offset.Zero
                detectDragGestures(
                    onDragStart = { drag = Offset.Zero },
                    onDrag = { _, delta -> drag += delta },
                    onDragEnd = {
                        val x = abs(drag.x)
                        val y = abs(drag.y)
                        if (y > swipeThresholdPx && y > x) {
                            vm.swipeGame(if (drag.y < 0) 1 else -1)
                        } else if (x > swipeThresholdPx && x > y) {
                            vm.swipeClip(if (drag.x < 0) 1 else -1)
                        }
                    },
                )
            }
            .pointerInput(vm, gameId, clearFeed) {
                detectTapGestures(
                    onDoubleTap = {
                        vm.toggleLikeCurrent(forceLikeOnly = true) { showDoubleTapHeart = true }
                    },
                    onLongPress = if (clearFeed) { { exitClearFeed() } } else null,
                    onTap = { vm.toggleVideoPauseByTap() },
                )
            },
    ) {
        chrome()
        if (showDoubleTapHeart) {
            HeartActionIcon(liked = true, modifier = Modifier.align(Alignment.Center).size(84.dp))
        }
    }
}

@Composable
internal fun BoxScope.ClearFeedActions(onExitClearFeed: () -> Unit, onPlay: () -> Unit) {
    val safeArea = Modifier.windowInsetsPadding(WindowInsets.safeDrawing)
    val buttonColors = ButtonDefaults.textButtonColors(
        containerColor = Color(0xB3000000),
        contentColor = Color.White,
    )
    val contentPadding = PaddingValues(horizontal = 12.dp)
    TextButton(
        onClick = onExitClearFeed,
        modifier = Modifier.align(Alignment.TopStart).then(safeArea).padding(start = 12.dp, top = 8.dp),
        colors = buttonColors,
        contentPadding = contentPadding,
    ) {
        Text("退出清屏", style = MaterialTheme.typography.labelMedium)
    }
    TextButton(
        onClick = onPlay,
        modifier = Modifier.align(Alignment.BottomStart).then(safeArea).padding(start = 12.dp, bottom = 8.dp),
        colors = buttonColors,
        contentPadding = contentPadding,
    ) {
        Text("▶ 秒玩", style = MaterialTheme.typography.labelMedium)
    }
}

@Composable
internal fun CatalogEmptyState(state: AndroidFeedUiState, onRetry: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxSize().padding(28.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(if (state.catalogSyncing) "正在加载游戏" else "暂无可玩游戏", color = Color.White)
        Text(state.catalogNotice, color = Color.LightGray, modifier = Modifier.padding(vertical = 16.dp))
        Button(onClick = onRetry, enabled = !state.catalogSyncing) {
            Text(if (state.catalogSyncing) "正在刷新…" else "刷新目录")
        }
    }
}
