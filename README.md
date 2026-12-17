# GameWars：五端「即刷即玩」分片式游戏平台工程仓库

GameWars 是面向 **① iOS（iPhone）、② Android 手机、③ iPad（iPadOS）、④ Android 平板 / 折叠屏、⑤ PC 桌面旗舰端（Windows / macOS）** 的零中间层损耗分片秒玩客户端与跨端核心引擎仓库，与云端底座 `GameWarsServer`（Cloudflare Workers + D1 + R2）协同工作。

## 工程模块总览

- **`crates/gamewars-core`**（五端共享无 GC Rust 核心引擎）：
  - `manifest.rs`：`gamewars.game.json` v1 序列化模型、1 GiB 总上限 / 32 MiB 单块 / 25 MiB 爽点首跳预算校验、二进制 ISO-BMFF MP4 `ftyp` + `moov/mvhd` `10–15s` 时长探针与纯 Rust 内容寻址目录打包器。
  - `storage.rs`：磁盘持久化内容寻址 LRU 游戏块缓存仓（移动端默认 `4 GiB`、PC 默认 `20 GiB`，开玩态锁定活跃块，`Seek + Take` O(1) 内存按区间读取）与物理分仓永久存档仓（CAS `revision` + `.conflict.json` 冲突保护，清缓存绝不丢存档）。
  - `scheduler.rs`：三级优先级 I/O 调度器（开玩态自动熔断后台预下载）。
  - `feed.rs`：两态（实机短片流 ↔ 原地秒开独占画布）状态机与紧急下架即时熔断。
  - `auth.rs` & `cloud.rs`：NAccount OAuth2 `S256` PKCE 挑战生成、`/v1/games/feed` 同步、按需分块回源、跨五端 CAS 云存档同步与 1 GiB 差量去重分块上传。
  - `engine.rs`：`GameWarsEngine` 线程安全统一门面与 `vfs_resolve` 流式虚拟文件系统。
- **`crates/gamewars-ffi`**（原生跨语言桥接库 `cdylib` + `staticlib`）：
  - `include/gamewars_core.h` & `src/c_api.rs`：供 iOS / iPadOS Swift `CGameWarsCore` 直接链接的 C-ABI 导出层。
  - `src/jni_api.rs`：供 Android 手机与平板 Kotlin `GameWarsCoreJni` 直接调用的 JNI 导出层。
- **`crates/gamewars-cli`**（原生创作者与自动化校验 CLI `gamewars-cli`）：
  - 支持 `verify`、`pack` 与 `upload`（按 `missingBlobs` 差量去重上传并自动提审）。
- **`clients/pc-tauri`**（⑤ PC 桌面旗舰端 · Tauri 2 `gamewars-desktop`）：
  - 注册异步流式协议 `gamewars-game`（Windows WebView2 `http://gamewars-game.localhost/<pubId>/<path>` / macOS `gamewars-game://localhost/<pubId>/<path>`），提供四栏桌面旗舰界面（即刷即玩流 + 手柄/F11 全屏、20 GiB 缓存与永久存档管理、1 GiB 创作者分片打包台、GameWarsServer 云同步与 NAccount 登录）。
- **`clients/ios-ipados`**（① iPhone + ③ iPadOS 原生 Swift + SwiftUI 客户端）：
  - 单实例 `WKWebView` 环形复用池 + `WKURLSchemeHandler` 零拷贝供流 + `AVPlayer` 首帧就绪即销毁硬解码器；`horizontalSizeClass` 自动切换 iPhone 竖屏四栏与 iPadOS 主舞台+窄控制轨（含 `GCController` 蓝牙手柄支持与 `PrivacyInfo.xcprivacy` 隐私清单）。
- **`clients/android`**（② Android 手机 + ④ Android 平板原生 Kotlin + Jetpack Compose 客户端）：
  - 单实例 `WebView` 复用池 + `https://game.gamewars.local` VFS 流式拦截 + Media3 `ExoPlayer`；`screenWidthDp >= 600` 自动切换手机 120Hz 单列流与平板/折叠屏 `NavigationRail` 双栏舞台，内置 Predictive Back 边缘防误触悬浮胶囊。
- **`protocol/GAMEWARS_GAME_SPEC.md`、`sdk/gamewars-sdk.js`、`samples/`**：
  - 通用 `< 5 KB` `gamewars-sdk.js` 与两款实机爽点分片示例游戏（《浮空刃城：机械龙战》《夜港疾风：极限追击》）。

## 本地编译与测试

```powershell
# 编译并测试全工作区（gamewars-core, gamewars-ffi, gamewars-cli, gamewars-desktop）
cargo test --workspace
cargo build --workspace

# 使用原生 Rust CLI 校验并打包分片示例游戏
.\target\debug\gamewars-cli.exe verify --source .\samples\sky-blade-bastion
```
