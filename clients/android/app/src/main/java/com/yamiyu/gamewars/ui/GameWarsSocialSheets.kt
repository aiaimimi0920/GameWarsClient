package com.yamiyu.gamewars.ui

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.yamiyu.gamewars.core.AndroidGameCreator
import com.yamiyu.gamewars.core.AndroidPublishedWork
import com.yamiyu.gamewars.core.AndroidWorksPage
import com.yamiyu.gamewars.core.GameSocialKind
import com.yamiyu.gamewars.core.GameWarsAndroidViewModel
import com.yamiyu.gamewars.core.gameLink
import kotlinx.coroutines.CancellationException

internal fun Context.shareGameWarsGame(title: String, clip: String, link: String?) {
    if (link == null) {
        Toast.makeText(this, "只有已上架作品可分享链接", Toast.LENGTH_SHORT).show()
        return
    }
    val share = Intent(Intent.ACTION_SEND).setType("text/plain")
        .putExtra(Intent.EXTRA_SUBJECT, title)
        .putExtra(Intent.EXTRA_TEXT, "$title · $clip\n$link")
    startActivity(Intent.createChooser(share, "分享 GameWars 爽点"))
}

@Composable
internal fun AccountWorksSheet(
    vm: GameWarsAndroidViewModel,
    principal: String?,
    authGeneration: Long,
    kind: GameSocialKind,
    onDismiss: () -> Unit,
) {
    val title = if (kind == GameSocialKind.Follow) "关注作者的作品" else "我${if (kind == GameSocialKind.Like) "喜欢" else "收藏"}的作品"
    if (principal == null) {
        AlertDialog(
            onDismissRequest = onDismiss,
            title = { Text(title) },
            text = { Text("在主页登录 NAccount 后，即可查看账号列表。") },
            confirmButton = { TextButton(onClick = onDismiss) { Text("知道了") } },
        )
    } else {
        key(authGeneration, kind) {
            PublishedWorksSheet(title, onDismiss, fetch = { vm.socialClient(authGeneration).library(kind, it) })
        }
    }
}

@Composable
internal fun CreatorWorksSheet(
    vm: GameWarsAndroidViewModel,
    creator: AndroidGameCreator,
    authGeneration: Long,
    following: Boolean,
    busy: Boolean,
    onDismiss: () -> Unit,
) {
    key(creator.id, authGeneration) {
        PublishedWorksSheet(
            title = "作者主页",
            onDismiss = onDismiss,
            fetch = { vm.socialClient(authGeneration).creator(creator.id, it) },
            initialCreator = creator,
            actions = {
                OutlinedButton(onClick = vm::toggleFollowCurrent, enabled = !busy) {
                    Text(if (following) "取消关注" else "关注作者")
                }
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PublishedWorksSheet(
    title: String,
    onDismiss: () -> Unit,
    fetch: suspend (String?) -> AndroidWorksPage,
    initialCreator: AndroidGameCreator? = null,
    actions: @Composable () -> Unit = {},
) {
    val context = LocalContext.current
    var author by remember { mutableStateOf(initialCreator) }
    var works by remember { mutableStateOf(emptyList<AndroidPublishedWork>()) }
    var loaded by remember { mutableStateOf(false) }
    var after by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(true) }
    var request by remember { mutableIntStateOf(0) }
    LaunchedEffect(request) {
        try {
            val page = fetch(after)
            author = page.creator ?: author
            works = works + page.items
            after = page.nextAfter
            loaded = true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = if (e.message?.contains("(401)") == true) "登录已失效，请重新登录" else "暂时无法加载作品"
        } finally {
            busy = false
        }
    }
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = DarkSheetBg) {
        LazyColumn(
            modifier = Modifier.fillMaxWidth().heightIn(max = 540.dp),
            contentPadding = PaddingValues(start = 18.dp, end = 18.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                Text(title, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                author?.let {
                    Text(it.label, style = MaterialTheme.typography.titleMedium)
                    if (it.bio.isNotEmpty()) Text(it.bio)
                }
                actions()
            }
            items(works, key = { it.publicationId }) { work ->
                ListItem(
                    headlineContent = { Text(work.title) },
                    supportingContent = { if (work.summary.isNotEmpty()) Text(work.summary, maxLines = 2) },
                    trailingContent = {
                        TextButton(onClick = {
                            gameLink(work.publicationId)?.let { link ->
                                try {
                                    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link)))
                                } catch (_: ActivityNotFoundException) {
                                    Toast.makeText(context, "未找到可以打开作品的浏览器", Toast.LENGTH_SHORT).show()
                                }
                            }
                        }) { Text("打开") }
                    },
                )
            }
            item {
                val message = error
                when {
                    busy -> Text("加载中…")
                    message != null -> Column {
                        Text(message)
                        TextButton(onClick = { error = null; busy = true; request++ }) { Text("重试") }
                    }
                    loaded && works.isEmpty() -> Text("暂无已上架作品")
                    after != null -> TextButton(onClick = { busy = true; request++ }) { Text("加载更多") }
                }
            }
        }
    }
}

@Composable
internal fun EditCreatorDialog(vm: GameWarsAndroidViewModel, authGeneration: Long, onDismiss: () -> Unit) {
    var name by remember { mutableStateOf("") }
    var bio by remember { mutableStateOf("") }
    var loaded by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(true) }
    var request by remember { mutableIntStateOf(0) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(request) {
        try {
            val client = vm.socialClient(authGeneration)
            if (saving) {
                client.updateCreator(name.trim(), bio.trim())
                vm.refreshSocial()
                onDismiss()
            } else {
                val creator = client.ownCreator()
                name = creator?.displayName.orEmpty()
                bio = creator?.bio.orEmpty()
                loaded = true
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = when {
                e.message?.contains("(401)") == true -> "登录已失效，请重新登录"
                e.message?.contains("INVALID_CREATOR_PROFILE") == true -> "请检查昵称和简介格式"
                saving -> "保存未确认，请重试"
                else -> "暂时无法读取作者资料"
            }
        } finally {
            busy = false
        }
    }
    AlertDialog(
        onDismissRequest = { if (!saving || !busy) onDismiss() },
        title = { Text("编辑公开作者资料") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (loaded) {
                    OutlinedTextField(name, { if (it.length <= 48) name = it }, enabled = !busy, singleLine = true, label = { Text("公开昵称") })
                    OutlinedTextField(bio, { if (it.length <= 200) bio = it }, enabled = !busy, maxLines = 4, label = { Text("公开简介") })
                }
                if (busy) Text(if (saving) "保存中…" else "加载中…")
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            TextButton(
                enabled = !busy && (!loaded || name.isNotBlank()),
                onClick = { saving = loaded; error = null; busy = true; request++ },
            ) { Text(if (loaded) "保存" else "重试") }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !saving || !busy) { Text("关闭") } },
    )
}
