package com.yamiyu.gamewars.ui

import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

internal val TikTokBlack = Color(0xFF000000)
internal val DarkPageBg = Color(0xFF0E0F14)
internal val DarkSheetBg = Color(0xFF161823)
internal val DarkCardBg = Color(0xFF1E202D)
internal val SubtleLine = Color(0x26FFFFFF)
internal val TikTokRose = Color(0xFFFE2C55)
internal val TikTokCyan = Color(0xFF25F4EE)
internal val TikTokGold = Color(0xFFFACE15)
internal val SecondaryGray = Color(0xFF9A9EA9)

@Composable
internal fun SearchMagnifierIcon(modifier: Modifier = Modifier.size(22.dp), tint: Color = Color.White) {
    Canvas(modifier = modifier) {
        val stroke = Stroke(width = 2.1.dp.toPx(), cap = StrokeCap.Round)
        val r = size.minDimension * 0.34f
        val center = Offset(size.width * 0.43f, size.height * 0.43f)
        drawCircle(color = tint, radius = r, center = center, style = stroke)
        drawLine(
            color = tint,
            start = Offset(center.x + r * 0.72f, center.y + r * 0.72f),
            end = Offset(size.width * 0.86f, size.height * 0.86f),
            strokeWidth = 2.2.dp.toPx(),
            cap = StrokeCap.Round,
        )
    }
}

@Composable
internal fun HeartActionIcon(liked: Boolean, modifier: Modifier = Modifier.size(32.dp)) {
    val fill = if (liked) TikTokRose else Color(0xF2FFFFFF)
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val path = Path().apply {
            moveTo(w * 0.50f, h * 0.86f)
            cubicTo(w * 0.14f, h * 0.62f, w * 0.05f, h * 0.32f, w * 0.27f, h * 0.18f)
            cubicTo(w * 0.39f, h * 0.10f, w * 0.47f, h * 0.18f, w * 0.50f, h * 0.27f)
            cubicTo(w * 0.53f, h * 0.18f, w * 0.61f, h * 0.10f, w * 0.73f, h * 0.18f)
            cubicTo(w * 0.95f, h * 0.32f, w * 0.86f, h * 0.62f, w * 0.50f, h * 0.86f)
            close()
        }
        drawPath(path = path, color = fill)
    }
}

@Composable
internal fun CommentSliceIcon(modifier: Modifier = Modifier.size(30.dp), tint: Color = Color(0xF2FFFFFF)) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val bubble = Path().apply {
            addOval(androidx.compose.ui.geometry.Rect(w * 0.10f, h * 0.12f, w * 0.90f, h * 0.78f))
        }
        drawPath(path = bubble, color = tint)
        val tail = Path().apply {
            moveTo(w * 0.28f, h * 0.72f)
            lineTo(w * 0.18f, h * 0.90f)
            lineTo(w * 0.44f, h * 0.75f)
            close()
        }
        drawPath(path = tail, color = tint)
        val dotColor = Color(0xFF161823)
        val dotR = w * 0.048f
        drawCircle(dotColor, dotR, Offset(w * 0.36f, h * 0.45f))
        drawCircle(dotColor, dotR, Offset(w * 0.50f, h * 0.45f))
        drawCircle(dotColor, dotR, Offset(w * 0.64f, h * 0.45f))
    }
}

@Composable
internal fun BookmarkActionIcon(saved: Boolean, modifier: Modifier = Modifier.size(29.dp)) {
    val fill = if (saved) TikTokGold else Color(0xF2FFFFFF)
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val path = Path().apply {
            moveTo(w * 0.22f, h * 0.14f)
            lineTo(w * 0.78f, h * 0.14f)
            lineTo(w * 0.78f, h * 0.88f)
            lineTo(w * 0.50f, h * 0.69f)
            lineTo(w * 0.22f, h * 0.88f)
            close()
        }
        drawPath(path = path, color = fill)
    }
}

@Composable
internal fun ShareArrowIcon(modifier: Modifier = Modifier.size(30.dp), tint: Color = Color(0xF2FFFFFF)) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val path = Path().apply {
            moveTo(w * 0.56f, h * 0.16f)
            lineTo(w * 0.90f, h * 0.46f)
            lineTo(w * 0.56f, h * 0.75f)
            lineTo(w * 0.56f, h * 0.57f)
            cubicTo(w * 0.34f, h * 0.57f, w * 0.21f, h * 0.66f, w * 0.12f, h * 0.84f)
            cubicTo(w * 0.15f, h * 0.52f, w * 0.31f, h * 0.35f, w * 0.56f, h * 0.34f)
            close()
        }
        drawPath(path = path, color = tint)
    }
}

private val DiscOuterBrush = Brush.radialGradient(
    colors = listOf(Color(0xFF343846), Color(0xFF14161D), Color(0xFF2A2E3B)),
)
private val DiscInnerBrush = Brush.linearGradient(listOf(TikTokRose, TikTokCyan))

@Composable
internal fun SpinningGameDisc(title: String, isSpinning: Boolean, modifier: Modifier = Modifier) {
    // 仅在 isSpinning 为真时驱动动画，并把旋转推迟到 graphicsLayer 绘制阶段，实现 0 重组/秒且暂停后 0 Choreographer 唤醒。
    val angle = remember { Animatable(0f) }
    LaunchedEffect(isSpinning) {
        if (isSpinning) {
            angle.snapTo(angle.value % 360f)
            angle.animateTo(
                targetValue = angle.value + 360f,
                animationSpec = infiniteRepeatable(tween(durationMillis = 7200, easing = LinearEasing)),
            )
        } else {
            angle.stop()
        }
    }
    val glyph = title.trim().firstOrNull()?.toString() ?: "T"
    Box(
        modifier = modifier
            .size(40.dp)
            .graphicsLayer { rotationZ = angle.value }
            .clip(CircleShape)
            .background(DiscOuterBrush)
            .border(1.5.dp, Color(0x55FFFFFF), CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier = Modifier
                .size(22.dp)
                .clip(CircleShape)
                .background(DiscInnerBrush),
            contentAlignment = Alignment.Center,
        ) {
            Text(glyph, color = Color.White, fontSize = 10.sp, fontWeight = FontWeight.ExtraBold, maxLines = 1)
        }
    }
}

@Composable
internal fun HomeNavIcon(selected: Boolean, size: Dp = 21.dp) {
    val tint = if (selected) Color.White else SecondaryGray
    Canvas(modifier = Modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val path = Path().apply {
            moveTo(w * 0.50f, h * 0.14f)
            lineTo(w * 0.88f, h * 0.46f)
            lineTo(w * 0.78f, h * 0.46f)
            lineTo(w * 0.78f, h * 0.86f)
            lineTo(w * 0.58f, h * 0.86f)
            lineTo(w * 0.58f, h * 0.60f)
            lineTo(w * 0.42f, h * 0.60f)
            lineTo(w * 0.42f, h * 0.86f)
            lineTo(w * 0.22f, h * 0.86f)
            lineTo(w * 0.22f, h * 0.46f)
            lineTo(w * 0.12f, h * 0.46f)
            close()
        }
        if (selected) {
            drawPath(path, color = tint)
        } else {
            drawPath(path, color = tint, style = Stroke(width = 1.8.dp.toPx(), join = StrokeJoin.Round))
        }
    }
}

@Composable
internal fun CompassNavIcon(selected: Boolean, size: Dp = 21.dp) {
    val tint = if (selected) Color.White else SecondaryGray
    Canvas(modifier = Modifier.size(size)) {
        val w = this.size.width
        val r = this.size.minDimension * 0.40f
        val c = Offset(w * 0.5f, this.size.height * 0.5f)
        drawCircle(color = tint, radius = r, center = c, style = Stroke(width = 1.8.dp.toPx()))
        val needle = Path().apply {
            moveTo(w * 0.64f, w * 0.36f)
            lineTo(w * 0.55f, w * 0.55f)
            lineTo(w * 0.36f, w * 0.64f)
            lineTo(w * 0.45f, w * 0.45f)
            close()
        }
        drawPath(needle, color = tint)
    }
}

@Composable
internal fun VaultNavIcon(selected: Boolean, size: Dp = 21.dp) {
    val tint = if (selected) Color.White else SecondaryGray
    Canvas(modifier = Modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.15f, h * 0.18f),
            size = Size(w * 0.70f, h * 0.64f),
            cornerRadius = CornerRadius(3.dp.toPx()),
            style = Stroke(width = 1.8.dp.toPx()),
        )
        drawLine(
            color = tint,
            start = Offset(w * 0.32f, h * 0.45f),
            end = Offset(w * 0.68f, h * 0.45f),
            strokeWidth = 1.8.dp.toPx(),
            cap = StrokeCap.Round,
        )
    }
}

@Composable
internal fun ProfileNavIcon(selected: Boolean, size: Dp = 21.dp) {
    val tint = if (selected) Color.White else SecondaryGray
    Canvas(modifier = Modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val stroke = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round)
        drawCircle(color = tint, radius = w * 0.17f, center = Offset(w * 0.5f, h * 0.33f), style = stroke)
        val shoulders = Path().apply {
            moveTo(w * 0.20f, h * 0.84f)
            cubicTo(w * 0.22f, h * 0.60f, w * 0.78f, h * 0.60f, w * 0.80f, h * 0.84f)
        }
        drawPath(shoulders, color = tint, style = stroke)
    }
}

@Composable
internal fun DouyinDualTonePlayPill(modifier: Modifier = Modifier) {
    // 抖音 Lite 标志性底部中央双色撞色胶囊：左侧青色错位 + 右侧玫红错位 + 纯白实心秒玩键
    Box(modifier = modifier.size(width = 46.dp, height = 30.dp), contentAlignment = Alignment.Center) {
        Box(
            modifier = Modifier
                .align(Alignment.CenterStart)
                .size(width = 38.dp, height = 28.dp)
                .background(TikTokCyan, RoundedCornerShape(8.dp)),
        )
        Box(
            modifier = Modifier
                .align(Alignment.CenterEnd)
                .size(width = 38.dp, height = 28.dp)
                .background(TikTokRose, RoundedCornerShape(8.dp)),
        )
        Box(
            modifier = Modifier
                .size(width = 38.dp, height = 28.dp)
                .background(Color.White, RoundedCornerShape(8.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Canvas(modifier = Modifier.size(13.dp)) {
                val p = Path().apply {
                    moveTo(size.width * 0.22f, size.height * 0.14f)
                    lineTo(size.width * 0.88f, size.height * 0.50f)
                    lineTo(size.width * 0.22f, size.height * 0.86f)
                    close()
                }
                drawPath(p, color = TikTokBlack)
            }
        }
    }
}
