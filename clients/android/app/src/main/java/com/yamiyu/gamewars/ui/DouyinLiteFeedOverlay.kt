package com.yamiyu.gamewars.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.yamiyu.gamewars.core.AndroidClipOption
import com.yamiyu.gamewars.core.AndroidFeedUiState
import com.yamiyu.gamewars.core.GameSocialKind
import com.yamiyu.gamewars.core.GameWarsAndroidViewModel
import com.yamiyu.gamewars.core.gameLink

private val FeedTextShadow = Shadow(
    color = Color(0xCC000000),
    offset = Offset(0f, 2f),
    blurRadius = 6f,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun DouyinLiteFeedOverlay(
    vm: GameWarsAndroidViewModel,
    state: AndroidFeedUiState,
    onOpenSearch: () -> Unit,
    onEnterClearFeed: () -> Unit,
) {
    val context = LocalContext.current
    var showSliceSheet by remember(state.publicationId) { mutableStateOf(false) }
    var showAuthor by remember(state.publicationId, state.authGeneration) { mutableStateOf(false) }
    var showFollowing by remember { mutableStateOf(false) }
    val creator = state.social?.creator
    val likeLabel = state.social?.let { formatCompactCount(it.likeCount) } ?: "喜欢"
    val bookmarkLabel = state.social?.let { formatCompactCount(it.bookmarkCount) } ?: "收藏"

    Box(modifier = Modifier.fillMaxSize()) {
        // 顶部与底部轻量渐变遮罩（完全去除厚重黑框卡片，保证短片画面无遮挡通透呈现）
        Box(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .height(108.dp)
                .background(
                    Brush.verticalGradient(
                        listOf(Color(0x88000000), Color(0x33000000), Color.Transparent),
                    ),
                ),
        )
        Box(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .height(210.dp)
                .background(
                    Brush.verticalGradient(
                        listOf(Color.Transparent, Color(0x7A000000), Color(0xCC000000)),
                    ),
                ),
        )

        // 单击暂停指示（对标抖音 Lite 中央半透明播放三角）
        if (state.videoPausedByTap) {
            Box(
                modifier = Modifier
                    .align(Alignment.Center)
                    .size(64.dp)
                    .background(Color(0x66000000), CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Text("▶", color = Color(0xDDFFFFFF), fontSize = 28.sp)
            }
        }

        // 1. 顶部频道栏：左上清屏，居中「关注 | 推荐」，右上搜索
        Box(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .statusBarsPadding()
                .padding(horizontal = 16.dp, vertical = 10.dp),
        ) {
            TextButton(
                onClick = onEnterClearFeed,
                modifier = Modifier.align(Alignment.CenterStart),
                contentPadding = PaddingValues(horizontal = 8.dp),
            ) {
                Text("清屏", color = Color.White, style = MaterialTheme.typography.labelMedium.copy(shadow = FeedTextShadow))
            }
            Row(
                modifier = Modifier.align(Alignment.Center),
                horizontalArrangement = Arrangement.spacedBy(24.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TopChannelTab(
                    label = "关注",
                    selected = showFollowing,
                    onClick = { showFollowing = true },
                )
                TopChannelTab(
                    label = "推荐",
                    selected = !showFollowing,
                    onClick = { showFollowing = false },
                )
            }
            Box(
                modifier = Modifier
                    .align(Alignment.CenterEnd)
                    .size(36.dp)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = onOpenSearch,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                SearchMagnifierIcon()
            }
        }

        Text(
            state.catalogNotice,
            color = Color.LightGray,
            fontSize = 12.sp,
            maxLines = 3,
            modifier = Modifier.align(Alignment.TopCenter).statusBarsPadding()
                .padding(start = 16.dp, end = 16.dp, top = 60.dp),
        )

        // 2. 右侧悬浮互动轨（作者、喜欢、选段、收藏、分享）
        Column(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .padding(end = 10.dp, bottom = 16.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (creator != null) {
                GameCreatorAvatarBadge(
                    title = creator.label,
                    followed = state.isCurrentFollowed,
                    onOpen = { showAuthor = true },
                )
            }

            RailIconStat(
                label = likeLabel,
                onClick = { vm.toggleLikeCurrent() },
            ) {
                HeartActionIcon(liked = state.isCurrentLiked)
            }

            RailIconStat(
                label = "爽点 ${maxOf(1, state.totalClips)}",
                onClick = { showSliceSheet = true },
            ) {
                CommentSliceIcon()
            }

            RailIconStat(
                label = bookmarkLabel,
                onClick = { vm.toggleBookmarkCurrent() },
            ) {
                BookmarkActionIcon(saved = state.isCurrentBookmarked)
            }

            RailIconStat(
                label = "分享",
                onClick = {
                    context.shareGameWarsGame(
                        state.title, state.clipTitle,
                        gameLink(state.publicationId, if (state.clipKind == "overview") "~overview" else state.sliceId),
                    )
                },
            ) {
                ShareArrowIcon()
            }

            SpinningGameDisc(
                title = state.title,
                isSpinning = !state.videoPausedByTap,
                modifier = Modifier.clickable { showSliceSheet = true },
            )
        }

        // 3. 左下无框悬浮信息区：抖音小游戏式秒玩锚点 + @游戏名 + 爽点描述与装备话题标签
        Column(
            modifier = Modifier
                .align(Alignment.BottomStart)
                .fillMaxWidth()
                .padding(start = 14.dp, end = 78.dp, bottom = 14.dp),
            verticalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                // 抖音小游戏原生悬浮锚点胶囊：右侧「选段」无权重优先测量完整宽度，左侧锚点自适应剩余空间单行省略
                Surface(
                    onClick = { vm.enterPlay(false, state.publicationId) },
                    modifier = Modifier.weight(1f, fill = false),
                    color = Color(0xCC1B1E2B),
                    shape = RoundedCornerShape(7.dp),
                    border = BorderStroke(0.8.dp, Color(0x45FFFFFF)),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 9.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(18.dp)
                                .background(TikTokRose, RoundedCornerShape(4.dp)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text("▶", color = Color.White, fontSize = 10.sp, fontWeight = FontWeight.Bold)
                        }
                        Text(
                            text = "秒玩 · " + state.clipTitle.ifEmpty { "当前爽点" },
                            color = Color.White,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        Text("▸", color = TikTokCyan, fontSize = 12.sp, fontWeight = FontWeight.ExtraBold, maxLines = 1, softWrap = false)
                    }
                }

                Surface(
                    onClick = { showSliceSheet = true },
                    color = Color(0x99161823),
                    shape = RoundedCornerShape(7.dp),
                    border = BorderStroke(0.8.dp, Color(0x38FFFFFF)),
                ) {
                    Text(
                        text = "选段 ${state.clipIndex + 1}/${maxOf(1, state.totalClips)}",
                        color = Color(0xF2FFFFFF),
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        softWrap = false,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                    )
                }
            }

            Text(
                text = creator?.let { "@${it.label}" } ?: if (state.isLocalSample) "内置样例 · 仅本机" else state.title,
                color = Color.White,
                style = TextStyle(
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Bold,
                    shadow = FeedTextShadow,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = if (creator != null) Modifier.clickable { showAuthor = true } else Modifier,
            )
            state.socialError?.let {
                Text("$it · 重试", color = Color.White, fontSize = 12.sp, modifier = Modifier.clickable { vm.refreshSocial() })
            }

            val hashtagLine = remember(state.summary, state.loadoutTags) {
                val tagsPart = state.loadoutTags.joinToString(" ") { "#$it" }
                if (tagsPart.isEmpty()) state.summary else "${state.summary} $tagsPart"
            }
            if (hashtagLine.isNotEmpty()) {
                Text(
                    text = hashtagLine,
                    color = Color(0xF0FFFFFF),
                    style = TextStyle(
                        fontSize = 13.5.sp,
                        lineHeight = 18.sp,
                        shadow = FeedTextShadow,
                    ),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        // 4. 紧贴底栏上沿的 2dp 极细短片/分片进度线（与抖音 Lite 底边播放进度条完全一致）
        Row(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .height(2.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            val segCount = maxOf(1, state.totalClips)
            for (i in 0 until segCount) {
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .background(if (i == state.clipIndex) Color(0xE6FFFFFF) else Color(0x3DFFFFFF)),
                )
            }
        }
    }

    if (showSliceSheet) {
        ModalBottomSheet(
            onDismissRequest = { showSliceSheet = false },
            containerColor = DarkSheetBg,
            contentColor = Color.White,
        ) {
            SlicePickerSheetContent(
                state = state,
                onSelectClipAndPreview = { idx ->
                    vm.selectClipIndex(idx)
                    showSliceSheet = false
                },
                onPlaySlice = { idx ->
                    vm.selectClipIndex(idx)
                    showSliceSheet = false
                    vm.enterPlay(false, state.publicationId)
                },
                onPlayFullCampaign = {
                    showSliceSheet = false
                    vm.enterPlay(true, state.publicationId)
                },
            )
        }
    }
    if (showAuthor && creator != null) {
        CreatorWorksSheet(vm, creator, state.authGeneration, state.isCurrentFollowed, state.socialBusy) { showAuthor = false }
    }
    if (showFollowing) {
        AccountWorksSheet(vm, state.principal, state.authGeneration, GameSocialKind.Follow) { showFollowing = false }
    }
}

@Composable
private fun TopChannelTab(label: String, selected: Boolean, onClick: () -> Unit) {
    Column(
        modifier = Modifier.clickable(
            interactionSource = remember { MutableInteractionSource() },
            indication = null,
            onClick = onClick,
        ),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            text = label,
            color = if (selected) Color.White else Color(0xB8FFFFFF),
            style = TextStyle(
                fontSize = if (selected) 17.sp else 16.sp,
                fontWeight = if (selected) FontWeight.Bold else FontWeight.SemiBold,
                shadow = FeedTextShadow,
            ),
            maxLines = 1,
            softWrap = false,
        )
        Spacer(modifier = Modifier.height(5.dp))
        Box(
            modifier = Modifier
                .width(24.dp)
                .height(2.5.dp)
                .background(
                    color = if (selected) Color.White else Color.Transparent,
                    shape = RoundedCornerShape(2.dp),
                ),
        )
    }
}

@Composable
private fun GameCreatorAvatarBadge(
    title: String,
    followed: Boolean,
    onOpen: () -> Unit,
) {
    val glyph = title.trim().firstOrNull()?.toString() ?: "T"
    Box(
        modifier = Modifier
            .width(48.dp)
            .height(56.dp)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClickLabel = "作者主页",
                onClick = onOpen,
            ),
        contentAlignment = Alignment.TopCenter,
    ) {
        Box(
            modifier = Modifier
                .size(46.dp)
                .clip(CircleShape)
                .background(Brush.linearGradient(listOf(Color(0xFF28354A), Color(0xFF151924))))
                .border(1.8.dp, Color.White, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(glyph, color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.ExtraBold, maxLines = 1)
        }
        Box(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .size(20.dp)
                .clip(CircleShape)
                .background(if (followed) Color(0xFF2A2E3D) else TikTokRose)
                .border(1.dp, Color.White, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = if (followed) "✓" else "人",
                color = Color.White,
                fontSize = 12.sp,
                fontWeight = FontWeight.ExtraBold,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun RailIconStat(
    label: String,
    onClick: () -> Unit,
    icon: @Composable () -> Unit,
) {
    Column(
        modifier = Modifier.clickable(
            interactionSource = remember { MutableInteractionSource() },
            indication = null,
            onClick = onClick,
        ),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        icon()
        Text(
            text = label,
            color = Color.White,
            style = TextStyle(fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, shadow = FeedTextShadow),
            maxLines = 1,
            softWrap = false,
        )
    }
}

@Composable
private fun SlicePickerSheetContent(
    state: AndroidFeedUiState,
    onSelectClipAndPreview: (Int) -> Unit,
    onPlaySlice: (Int) -> Unit,
    onPlayFullCampaign: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 8.dp)
            .navigationBarsPadding(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            text = "${state.title} · 分片爽点选集",
            color = Color.White,
            fontSize = 16.sp,
            fontWeight = FontWeight.Bold,
        )
        Text(
            text = "任选一段爽点直接满配开打，或从第 1 章起点开启完整游玩",
            color = SecondaryGray,
            fontSize = 12.sp,
        )

        state.clips.forEach { clip: AndroidClipOption ->
            val isCurrent = clip.index == state.clipIndex
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { onSelectClipAndPreview(clip.index) },
                color = if (isCurrent) Color(0xFF252838) else DarkCardBg,
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, if (isCurrent) TikTokRose else SubtleLine),
            ) {
                Row(
                    modifier = Modifier.padding(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            text = (if (clip.kind == "overview") "[概览] " else "[爽点] ") + clip.title,
                            color = Color.White,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = if (clip.loadoutTags.isEmpty()) "实机高光 ${clip.durationSec}s" else "进入即得：" + clip.loadoutTags.joinToString(" · "),
                            color = SecondaryGray,
                            fontSize = 11.5.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (clip.kind == "climaxSlice") {
                        Button(
                            onClick = { onPlaySlice(clip.index) },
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
            onClick = onPlayFullCampaign,
            modifier = Modifier.fillMaxWidth().height(44.dp),
            shape = RoundedCornerShape(10.dp),
            border = BorderStroke(1.dp, SubtleLine),
        ) {
            Text("从头开启完整游戏（跳过预设装备）", color = Color.White, fontSize = 13.sp, maxLines = 1, softWrap = false)
        }
        Spacer(modifier = Modifier.height(8.dp))
    }
}

private fun formatCompactCount(count: Long): String {
    return when {
        count >= 10_000 -> String.format("%.1fW", count / 10_000.0)
        count >= 1_000 -> String.format("%,d", count)
        else -> count.toString()
    }
}
