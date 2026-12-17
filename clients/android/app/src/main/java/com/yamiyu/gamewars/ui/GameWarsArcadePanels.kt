package com.yamiyu.gamewars.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.yamiyu.gamewars.core.AndroidCatalogGame
import com.yamiyu.gamewars.core.AndroidFeedUiState
import com.yamiyu.gamewars.core.GameSocialKind
import com.yamiyu.gamewars.core.GameWarsAndroidViewModel

/**
 * 抖音 Lite 五栏紧凑底栏 (52dp)：
 * [0] 首页 · [1] 发现 · [中央双色秒玩键] · [2] 游廊 · [3] 主页
 */
@Composable
internal fun DouyinLiteBottomBar(
    selectedTab: Int,
    canPlay: Boolean,
    onSelectTab: (Int) -> Unit,
    onCenterInstantPlay: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(TikTokBlack)
            .navigationBarsPadding(),
    ) {
        Box(modifier = Modifier.fillMaxWidth().height(0.5.dp).background(SubtleLine))
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(52.dp)
                .padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BottomNavSlot(
                label = "首页",
                selected = selectedTab == 0,
                onClick = { onSelectTab(0) },
                modifier = Modifier.weight(1f),
            ) { HomeNavIcon(selected = selectedTab == 0) }

            BottomNavSlot(
                label = "发现",
                selected = selectedTab == 1,
                onClick = { onSelectTab(1) },
                modifier = Modifier.weight(1f),
            ) { CompassNavIcon(selected = selectedTab == 1) }

            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .clickable(
                        enabled = canPlay,
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = onCenterInstantPlay,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                if (canPlay) DouyinDualTonePlayPill()
                else Text("暂无游戏", color = SecondaryGray, fontSize = 11.sp)
            }

            BottomNavSlot(
                label = "游廊",
                selected = selectedTab == 2,
                onClick = { onSelectTab(2) },
                modifier = Modifier.weight(1f),
            ) { VaultNavIcon(selected = selectedTab == 2) }

            BottomNavSlot(
                label = "主页",
                selected = selectedTab == 3,
                onClick = { onSelectTab(3) },
                modifier = Modifier.weight(1f),
            ) { ProfileNavIcon(selected = selectedTab == 3) }
        }
    }
}

@Composable
private fun BottomNavSlot(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: @Composable () -> Unit,
) {
    Column(
        modifier = modifier
            .fillMaxHeight()
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            ),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        icon()
        Spacer(modifier = Modifier.height(2.dp))
        Text(
            text = label,
            color = if (selected) Color.White else SecondaryGray,
            fontSize = 10.5.sp,
            fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
            maxLines = 1,
            softWrap = false,
        )
    }
}

@Composable
internal fun FloatingPlayCapsule(
    vm: GameWarsAndroidViewModel,
    capsuleExpanded: Boolean,
    onCollapseCapsule: () -> Unit,
    onToggleCapsule: () -> Unit,
    modifier: Modifier = Modifier,
) {
    // 抖音小游戏式半透明极简悬浮返回胶囊：锚定左上安全区，零霓虹刺眼边框，不遮挡中部画布与底部触控
    Surface(
        modifier = modifier,
        color = Color(0xBF12141E),
        shape = RoundedCornerShape(16.dp),
        border = BorderStroke(0.8.dp, Color(0x38FFFFFF)),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 6.dp, vertical = 3.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(
                onClick = {
                    onCollapseCapsule()
                    vm.exitPlayToFeed()
                },
                modifier = Modifier.height(28.dp),
                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
            ) {
                Text("‹ 返回流", color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false)
            }
            Box(modifier = Modifier.width(0.8.dp).height(14.dp).background(Color(0x33FFFFFF)))
            if (capsuleExpanded) {
                TextButton(
                    onClick = {
                        onCollapseCapsule()
                        vm.swipeGame(1)
                    },
                    modifier = Modifier.height(28.dp),
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                ) {
                    Text("下一款 ↓", color = TikTokCyan, fontSize = 12.sp, maxLines = 1, softWrap = false)
                }
                TextButton(
                    onClick = {
                        onCollapseCapsule()
                        vm.enterPlay(true)
                    },
                    modifier = Modifier.height(28.dp),
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                ) {
                    Text("完整版", color = Color.White, fontSize = 12.sp, maxLines = 1, softWrap = false)
                }
            }
            TextButton(
                onClick = onToggleCapsule,
                modifier = Modifier.height(28.dp).defaultMinSize(minWidth = 28.dp),
                contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
            ) {
                Text(
                    text = if (capsuleExpanded) "✕" else "⋯",
                    color = Color(0xCCFFFFFF),
                    fontSize = 12.sp,
                    maxLines = 1,
                    softWrap = false,
                )
            }
        }
    }
}

@Composable
internal fun DiscoverGamesScreen(
    state: AndroidFeedUiState,
    onJumpAndWatch: (String) -> Unit,
    onJumpAndPlay: (String) -> Unit,
) {
    var query by rememberSaveable { mutableStateOf("") }
    var filterTag by rememberSaveable { mutableStateOf("all") }

    val filtered = remember(state.catalogGames, query, filterTag) {
        val q = query.trim()
        if (q.isEmpty() && filterTag == "all") return@remember state.catalogGames
        state.catalogGames.filter { g ->
            val matchFilter = when (filterTag) {
                "portrait" -> g.orientation == "portrait"
                "landscape" -> g.orientation != "portrait"
                else -> true
            }
            matchFilter && (q.isEmpty() ||
                g.title.contains(q, ignoreCase = true) ||
                g.summary.contains(q, ignoreCase = true) ||
                g.loadoutTags.any { it.contains(q, ignoreCase = true) })
        }
    }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(DarkPageBg)
            .statusBarsPadding(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            OutlinedTextField(
                value = query,
                onValueChange = { query = it },
                modifier = Modifier.fillMaxWidth(),
                singleLine = true,
                placeholder = { Text("搜索爽点游戏、装备或玩法…", color = SecondaryGray, fontSize = 13.sp) },
                leadingIcon = { SearchMagnifierIcon(modifier = Modifier.size(18.dp), tint = SecondaryGray) },
                shape = RoundedCornerShape(10.dp),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedContainerColor = DarkCardBg,
                    unfocusedContainerColor = DarkCardBg,
                    focusedTextColor = Color.White,
                    unfocusedTextColor = Color.White,
                    focusedBorderColor = TikTokRose,
                    unfocusedBorderColor = SubtleLine,
                ),
            )
        }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChipPill("全部爽点", filterTag == "all") { filterTag = "all" }
                FilterChipPill("竖屏单手", filterTag == "portrait") { filterTag = "portrait" }
                FilterChipPill("横版战场", filterTag == "landscape") { filterTag = "landscape" }
            }
        }
        if (filtered.isEmpty()) {
            item {
                Text(
                    if (state.catalogGames.isEmpty()) state.catalogNotice else "没有匹配的游戏",
                    color = SecondaryGray,
                )
            }
        }

        items(filtered, key = AndroidCatalogGame::publicationId) { item ->
            Surface(
                modifier = Modifier.fillMaxWidth(),
                color = DarkCardBg,
                shape = RoundedCornerShape(12.dp),
                border = BorderStroke(1.dp, SubtleLine),
            ) {
                Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = item.title,
                            color = Color.White,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = if (item.orientation == "portrait") "竖屏 9:16" else "横版 16:9",
                            color = TikTokCyan,
                            fontSize = 11.sp,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                    if (item.summary.isNotEmpty()) {
                        Text(item.summary, color = SecondaryGray, fontSize = 12.5.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                    if (item.loadoutTags.isNotEmpty()) {
                        Text(
                            text = item.loadoutTags.joinToString("  ") { "#$it" },
                            color = Color(0xFFE5E9F2),
                            fontSize = 12.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(
                            onClick = { onJumpAndPlay(item.publicationId) },
                            modifier = Modifier.weight(1.2f).height(40.dp),
                            shape = RoundedCornerShape(8.dp),
                            colors = ButtonDefaults.buttonColors(containerColor = TikTokRose, contentColor = Color.White),
                        ) {
                            Text("▶ 秒玩爽点", fontSize = 13.sp, fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false)
                        }
                        OutlinedButton(
                            onClick = { onJumpAndWatch(item.publicationId) },
                            modifier = Modifier.weight(1f).height(40.dp),
                            shape = RoundedCornerShape(8.dp),
                            border = BorderStroke(1.dp, SubtleLine),
                        ) {
                            Text("看高光 (${item.totalClips}段)", color = Color.White, fontSize = 12.sp, maxLines = 1, softWrap = false)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun FilterChipPill(label: String, selected: Boolean, onClick: () -> Unit) {
    Surface(
        onClick = onClick,
        color = if (selected) TikTokRose else DarkCardBg,
        shape = RoundedCornerShape(16.dp),
        border = BorderStroke(1.dp, if (selected) TikTokRose else SubtleLine),
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.Bold else FontWeight.Normal,
            maxLines = 1,
            softWrap = false,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
        )
    }
}

@Composable
internal fun ArcadeVaultScreen(
    vm: GameWarsAndroidViewModel,
    state: AndroidFeedUiState,
    onQuickPlayGame: (String) -> Unit,
) {
    var showBookmarks by remember { mutableStateOf(false) }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(DarkPageBg)
            .statusBarsPadding()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("我的游廊", color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.Bold)
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            MetricTile(title = "4GiB 已缓存块", value = "${state.cachedBlobCount}", hint = "LRU 自动淘汰", accent = TikTokCyan, modifier = Modifier.weight(1f))
            MetricTile(title = "独立永久存档槽", value = "${state.permanentSaveCount}", hint = "清缓存 100% 保留", accent = TikTokGold, modifier = Modifier.weight(1f))
        }

        OutlinedButton(onClick = { showBookmarks = true }) { Text("账号收藏") }
        val samples = state.catalogGames.filter { it.publicationId.startsWith("local-") }
        val localBookmarks = samples.filter { it.gameId in state.bookmarkedGameIds }
        val savedOrAll = localBookmarks.ifEmpty { samples }
        Surface(
            modifier = Modifier.fillMaxWidth(),
            color = DarkCardBg,
            shape = RoundedCornerShape(12.dp),
            border = BorderStroke(1.dp, SubtleLine),
        ) {
            Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    text = if (localBookmarks.isEmpty()) "本地内置样例" else "本机收藏的样例",
                    color = Color.White,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Bold,
                )
                savedOrAll.forEach { g ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(g.title, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Text("共 ${g.totalClips} 段高光 · 秒开就绪", color = SecondaryGray, fontSize = 11.5.sp, maxLines = 1)
                        }
                        Button(
                            onClick = { onQuickPlayGame(g.publicationId) },
                            modifier = Modifier.height(34.dp),
                            shape = RoundedCornerShape(8.dp),
                            colors = ButtonDefaults.buttonColors(containerColor = TikTokRose, contentColor = Color.White),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 0.dp),
                        ) {
                            Text("秒玩", fontSize = 12.sp, fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false)
                        }
                    }
                }
            }
        }

        OutlinedButton(
            onClick = { vm.syncRemoteFeed() },
            enabled = !state.catalogSyncing,
            modifier = Modifier.fillMaxWidth().height(44.dp),
            shape = RoundedCornerShape(10.dp),
            border = BorderStroke(1.dp, SubtleLine),
        ) {
            Text(if (state.catalogSyncing) "正在刷新…" else "↻ 同步云端最新爽点游戏流", color = Color.White, maxLines = 1, softWrap = false)
        }
        OutlinedButton(
            onClick = { vm.clearBlobCache() },
            modifier = Modifier.fillMaxWidth().height(44.dp),
            shape = RoundedCornerShape(10.dp),
            border = BorderStroke(1.dp, SubtleLine),
        ) {
            Text("清理冷游戏块（永久保留存档）", color = TikTokCyan, maxLines = 1, softWrap = false)
        }
        Text(state.banner, color = SecondaryGray, fontSize = 12.sp)
    }
    if (showBookmarks) {
        AccountWorksSheet(vm, state.principal, state.authGeneration, GameSocialKind.Bookmark) { showBookmarks = false }
    }
}

@Composable
private fun MetricTile(title: String, value: String, hint: String, accent: Color, modifier: Modifier = Modifier) {
    Surface(
        modifier = modifier,
        color = DarkCardBg,
        shape = RoundedCornerShape(12.dp),
        border = BorderStroke(1.dp, SubtleLine),
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(title, color = SecondaryGray, fontSize = 12.sp, maxLines = 1)
            Text(value, color = accent, fontSize = 24.sp, fontWeight = FontWeight.ExtraBold, maxLines = 1)
            Text(hint, color = SecondaryGray, fontSize = 11.sp, maxLines = 1)
        }
    }
}

@Composable
internal fun ProfileAccountScreen(vm: GameWarsAndroidViewModel, state: AndroidFeedUiState) {
    val ctx = LocalContext.current
    var library by remember(state.authGeneration) { mutableStateOf<GameSocialKind?>(null) }
    var editing by remember(state.authGeneration) { mutableStateOf(false) }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(DarkPageBg)
            .statusBarsPadding()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // 抖音 Lite 风格个人主页头部：圆形头像 + 昵称/分仓 + 四列互动与存档统计
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            Box(
                modifier = Modifier
                    .size(64.dp)
                    .clip(CircleShape)
                    .background(Brush.linearGradient(listOf(TikTokRose, TikTokCyan)))
                    .border(2.dp, Color.White, CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Text("T", color = Color.White, fontSize = 26.sp, fontWeight = FontWeight.ExtraBold)
            }
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = state.principal ?: "本地访客玩家",
                    color = Color.White,
                    fontSize = 18.sp,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "存档隔离分仓：${state.saveNamespace}",
                    color = SecondaryGray,
                    fontSize = 12.sp,
                    maxLines = 1,
                )
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(DarkCardBg, RoundedCornerShape(12.dp))
                .padding(vertical = 12.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            for (kind in listOf(GameSocialKind.Follow, GameSocialKind.Like, GameSocialKind.Bookmark)) {
                TextButton(onClick = { library = kind }) { Text(kind.label, maxLines = 1) }
            }
            ProfileStatCol("${state.permanentSaveCount}", "存档槽")
        }

        if (state.principal == null) {
            Button(
                onClick = { vm.launchNAccountPkce(ctx) },
                modifier = Modifier.fillMaxWidth().height(46.dp),
                shape = RoundedCornerShape(10.dp),
                colors = ButtonDefaults.buttonColors(containerColor = TikTokRose, contentColor = Color.White),
            ) {
                Text("登录 NAccount 同步跨端云存档", fontWeight = FontWeight.Bold, maxLines = 1, softWrap = false)
            }
        } else {
            OutlinedButton(onClick = { editing = true }, modifier = Modifier.fillMaxWidth()) {
                Text("编辑作者资料")
            }
            OutlinedButton(
                onClick = { vm.signOut() },
                modifier = Modifier.fillMaxWidth().height(46.dp),
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, SubtleLine),
            ) {
                Text("退出当前账号（切回访客独立分仓）", color = Color.White, maxLines = 1, softWrap = false)
            }
        }

        Surface(
            modifier = Modifier.fillMaxWidth(),
            color = DarkCardBg,
            shape = RoundedCornerShape(12.dp),
            border = BorderStroke(1.dp, SubtleLine),
        ) {
            Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("账户存档物理隔离与纯粹游玩边界", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Bold)
                Text("• 访客与不同正式账号的存档分处独立目录，切换账号自动熔断在玩旧局，绝不串档；", color = SecondaryGray, fontSize = 12.sp)
                Text("• 移动端专注即刷即玩流与游廊互动，仅加载经爽点分片与 GameWarsSDK 核验的标准游戏。", color = SecondaryGray, fontSize = 12.sp)
            }
        }
    }
    library?.let { kind -> AccountWorksSheet(vm, state.principal, state.authGeneration, kind) { library = null } }
    if (editing && state.principal != null) EditCreatorDialog(vm, state.authGeneration) { editing = false }
}

@Composable
private fun ProfileStatCol(num: String, label: String) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(num, color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.ExtraBold, maxLines = 1)
        Text(label, color = SecondaryGray, fontSize = 11.5.sp, maxLines = 1)
    }
}
