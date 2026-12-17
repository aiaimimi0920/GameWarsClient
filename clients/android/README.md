# GameWars Android 手机与平板原生客户端（`clients/android` · Kotlin / Jetpack Compose）

本工程同时覆盖 **② Android 手机（`< 600dp`）** 与 **④ Android 平板 / 折叠屏展开态（`>= 600dp`）**，聚焦纯粹分片秒玩游戏流与跨五端云存档同步。

## 代码结构

- `settings.gradle.kts`、`build.gradle.kts`、`app/build.gradle.kts`、`app/src/main/AndroidManifest.xml`：支持 `resizeableActivity="true"`（平板与折叠屏无缝连续切换）与 `gamewars://oauth/callback` S256 PKCE 深链。
- `app/src/main/java/com/yamiyu/gamewars/core/GameWarsCoreJni.kt`：与 `crates/gamewars-ffi/src/jni_api.rs` 对齐的 JNI 绑定；社交接口只接收固定命令，不向 Kotlin 返回账号令牌。
- `app/src/main/java/com/yamiyu/gamewars/vfs/`：单实例 `WebView` 复用池，按发布隔离 `https://<pubId>.game.gamewars.local/<path>`，通过 `WebMessageListener` 引导游戏。WebView 资源流复用 256 KiB 正文窗口，按需从 `gamewars-core` 磁盘块仓续读，校验会话、ETag、长度和区间。冷回源仍须在 Rust 层取得整块并验证后才交付。
- `app/src/main/java/com/yamiyu/gamewars/core/GameWarsAndroidViewModel.kt`：自动区分 `android` 与 `android-tablet` 存档来源标识，Chrome Custom Tabs NAccount PKCE 登录。
- `app/src/main/java/com/yamiyu/gamewars/ui/MainActivity.kt`：Media3 `ExoPlayer` 单解码器复用（首帧就绪立即 `clearMediaItems()`），内置短片直接播放白名单 APK assets，不再额外提取 MP4；`screenWidthDp >= 600` 自适应 `NavigationBar`（手机）与 `NavigationRail` + 右侧控制轨（平板）、蓝牙手柄按键映射与 Predictive Back 边缘防误触悬浮胶囊。

## 编译 JNI `.so` 与 Android APK

```powershell
.\clients\android\scripts\build-jni.ps1
# 随后使用 Android Studio 或本地 Gradle Wrapper 执行 assembleDebug
```

## 首页清屏

点首页左上角「清屏」可隐藏导航、文案、互动控件和 Android 系统栏，只保留左上角「退出清屏」和左下角「秒玩」。上下滑换游戏、左右滑换片段、单击暂停或继续、双击点赞，均与普通模式相同。点「秒玩」直接进入当前爽点；点「退出清屏」、长按画面或按 Android 返回键恢复普通界面。清屏只作用于首页信息流，不改变开玩态的游戏控件。

## 作者、作品与账号互动

已上架作品显示作者与服务端互动计数；点作者可查看简介和已发布作品，关注的是作者而非单个游戏。登录后可在「主页」查看喜欢、收藏与关注作者的作品，并编辑自己的公开作者资料。纯内置样例带「仅本机」标记，不同步点赞和收藏，也不能生成公开分享链接。分享调用 Android 系统面板，接收者可在网页打开指定片段并秒玩，不要求安装 GameWars。

`assembleDebugAndroidTest` 生成独立联调 APK。GameWarsServer 的 `tests/run-gamewars-android-local.mjs` 使用 `adb reverse` 连接独占测试 Worker；正常应用仍使用正式网关，不读取测试令牌或本地配置。

## 目录空态与本机 MuMu 回归

目录刷新只替换远端条目，显式导入的内置样例独立保留。合法空页不等于请求失败或作品被撤销：空页显示“云端目录暂无游戏”；HTTP/超时/解析错误保留当前目录并显示失败原因；明确 `410` 下架撤销会移除作品并退出当前局。没有可玩项时隐藏首页游戏操作和底栏秒玩、禁用平板秒玩，显示原因与刷新入口。刷新请求不能迟到打断已启动的游戏，点击按发布 ID 而非旧目录索引定位。

仅本机验收构建（不发布）：

1. 运行 `scripts/build-jni.ps1` 更新双 ABI JNI，再在 Android 工程执行 `gradle :app:assembleDebug -PgamewarsCatalogFixture=true`。该 APK 包名为 `com.yamiyu.gamewars.catalogfixture`、显示名为「GameWars 目录验收」，不会覆盖原应用；只在这个显式测试构建中使用 `http://127.0.0.1:18765`，明文网络例外也只允许回环地址。
2. 在本机 `C:` 的可丢弃目录创建 UTF-8 无 BOM 的模式文件，内容为 `empty`。运行 `node clients/android/scripts/catalog-fixture.mjs <模式文件绝对路径>`，再执行 `adb -s <MuMu serial> reverse tcp:18765 tcp:18765`，安装上述独立 APK。
3. 在仓库根执行 `python clients/android/scripts/verify-catalog-mumu.py --adb <adb绝对路径> --serial <MuMu serial> --mode-file <模式文件> --output <本机证据目录>`。覆盖空目录、正常目录、503、真实读超时、畸形 JSON、明确下架，以及刷新、进程重启和点击进入/返回。截图/XML 与结果 JSON 存到证据目录；脚本会比较原应用游客存档 SHA-256，且不点击保存、清缓存或登录。若原应用不存在或无法只读其存档，先人工确认保护方式，不跳过检查。
4. 夹具服务拒绝全部 HTTP 写方法，`/fixture-stats` 可回读请求模式和拒绝写入次数。验收后停止该 Node 服务并移除这一条 `adb reverse`。不卸载、清数据或删除原应用；不要把测试 APK 当普通包分发。

独立测试包读取自身 `files/catalog-fixture-samples`（`true`/`false`）决定是否导入样例，脚本只覆盖该测试开关，不删块仓或存档。普通构建 `CATALOG_FIXTURE=false`，不读取此文件，API origin 和网络策略不变。测试依赖可见的 Compose/WebView 文本；赛车持续变动的 HUD 可能使 `uiautomator dump` 无法取得 idle，此路径用截图和真实返回操作补验，不把工具错误当产品失败或自动通过。

## 大资源与发现页性能回归

沿用独立目录验收环境，把模式文件内容设为 `resources`。更新 JNI，构建 `:app:assembleDebug :app:assembleDebugAndroidTest -PgamewarsCatalogFixture=true`，确认两个 APK 的包名分别是 `com.yamiyu.gamewars.catalogfixture` 和 `com.yamiyu.gamewars.catalogfixture.test` 再安装。不要覆盖日常包。

```powershell
adb -s <MuMu串号> shell am instrument -w -e probe resources com.yamiyu.gamewars.catalogfixture.test/com.yamiyu.gamewars.core.GameWarsSocialInstrumentation
```

仅接受带 `GAMEWARS_RESOURCES_OK` 的结果。专用块仓在独立包的 `cacheDir/vfs-resource-probe`；首次如为 `hot=false` 只预热，随后至少取 3 次新进程的 `hot=true` 结果。32 MiB 正文 SHA-256、跨窗 Range、HEAD、416、失效会话、缓冲区边界、20 款作品首尾切换均有断言。手动验收可在发现页搜索 `19`，点「看高光」，确认标题为「性能夹具 19」后秒玩并返回。测量口径见 [性能记录](../../docs/testing/ANDROID_RESOURCES_2026-12-13.md)。切回原模式后按目录回归流程收尾。

## Boss 击破回归

在上述独立验收包、MuMu 手机布局和 `empty` 本机夹具准备好后，运行 `python -B clients/android/scripts/verify-boss-mumu.py --adb <adb绝对路径> --serial <MuMu serial> --output <本机证据目录>`。脚本校验已导入 `game.js` 与仓库摘要一致，使用真实触控验证浮游炮连续推进两波、双刀推进一波、停手后战绩稳定及返回信息流，并比较原应用存档摘要；不会点击保存或登录。

样例战斗与生命周期自动回归：`node --test sdk/tests/sample-combat.test.mjs sdk/tests/sample-lifecycle.test.mjs sdk/tests/resources.test.mjs`。本轮 Android 样例缓存标记升为 `v6`，仅更新应用私有目录中的打包样例，不清除 `gamewars_core` 存档。验收结论见 `docs/testing/BOSS_PHASE_RECOVERY_2026-12-11.md`。

## 赛车短局回归

赛车爽点模式为 30 秒 / 1800m 挑战：有效漂移得分并逐管集气，碰撞损伤车况、减速并扣分；冲线、损毁或超时后结算，可重开。历史最佳与本局分分开，仍兼容 `best-run` / `bestScore`，结算和重开不自动保存。此阶段样例缓存标记更新为 `v7`，不清除存档。

在上述独立包、`empty` 本机夹具与 MuMu 1080×1920 手机布局准备好后，运行 `python -B clients/android/scripts/verify-race-mumu.py --adb <adb绝对路径> --serial <MuMu serial> --output <本机证据目录>`。脚本使用 Pillow 读取截图中的车辆颜色并发出真实触控，最多三次有界尝试冲线；不注入 WebView、不改预设、车况或计时。结算读取有超时和失败截图，未取得完整结果会明确失败，不把 HTML 占位当成真实首帧。脚本还核对已导入资源、游客身份、空闲零得分、护栏损毁、结算冻结、重开返回和原应用存档摘要，不点击保存或登录。

自动回归：`node --test sdk/tests/race-round.test.mjs sdk/tests/sample-combat.test.mjs sdk/tests/sample-lifecycle.test.mjs sdk/tests/resources.test.mjs`。受控速度/直道夹具只用于精确状态边界，真实标准预设另经 MuMu 验证；范围和证据见 `docs/testing/RACE_ROUND_RECOVERY_2026-12-11.md`。
