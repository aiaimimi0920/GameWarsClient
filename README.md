# GameWarsClient：五端「即刷即玩」分片式游戏平台客户端与引擎仓库

`GameWarsClient`（`v0.7.0`）是面向 **① iOS（iPhone）、② Android 手机、③ iPad（iPadOS）、④ Android 平板 / 折叠屏、⑤ PC 桌面旗舰端（Windows / macOS）** 的零中间层损耗分片秒玩客户端、跨端核心引擎与创作者工具链仓库，与云端服务 `GameWarsServer`（`https://gamewars.aiaimimi.com`）及统一认证中心 `NAccount`（`https://auth.aiaimimi.com`）协同工作。

## 工程模块总览

- **`crates/gamewars-core`**（五端共享无 GC Rust 核心引擎）：
  - `manifest.rs` & `packager.rs`：`gamewars.game.json` v1 模型、`1 GiB` 总上限 / `32 MiB` 单块 / `25 MiB` 爽点首跳预算校验、ISO-BMFF MP4 `ftyp` + `moov/mvhd` `10–15s` 时长探针与纯 Rust 内容寻址目录打包器。
  - `storage.rs` & `saves.rs`：磁盘持久化内容寻址 LRU 游戏块缓存仓（移动端默认 `4 GiB`、PC 默认 `20 GiB`，开玩态锁定活跃块，`Seek + Take` O(1) 内存按区间读取）与按账号物理隔离的永久存档仓（CAS `revision` + `.conflict.json` 冲突保护，清缓存绝不丢存档）。
  - `scheduler.rs` & `feed.rs`：三级优先级 I/O 调度器（开玩态自动熔断后台预取）与两态（实机短片流 ↔ 原地秒开独占画布）状态机。
  - `auth.rs` & `auth_loopback.rs`：NAccount OAuth2 `S256` PKCE 单次事务挑战、`127.0.0.1:43821/oauth/callback` 本地回环单次授权监听器与安全系统浏览器唤起。
  - `cloud.rs` & `cloud/creator.rs`：`/v1/games/feed` 同步、按需分块回源、跨端 CAS 云存档读写/删除、按清单 `slug` 自动匹配或登记游戏、差量 `missingBlobs` 去重上传提审、上架发布与即时下架。
  - `engine.rs` & `engine_io.rs`：`GameWarsEngine` 线程安全统一门面与 `vfs_resolve` 流式虚拟文件系统。
- **`crates/gamewars-ffi`**（原生跨语言桥接库 `cdylib` + `staticlib`）：
  - `include/gamewars_core.h` & `src/c_api.rs`：供 iOS / iPadOS Swift `CGameWarsCore` 直接链接的 C-ABI 导出层。
  - `src/jni_api.rs`：供 Android 手机与平板 Kotlin `GameWarsCoreJni` 直接调用的 JNI 导出层。
- **`crates/gamewars-cli`**（原生创作者与自动化发布 CLI `gamewars-cli`）：
  - 支持 `verify`、`pack`、`login`（一键系统浏览器 PKCE 回环登录并安全落盘本地会话）、`whoami`、`logout`、`games`、`versions`、`upload`（支持省略 `--game-id` 自动按 `slug` 匹配或创建游戏后差量上传提审）、`publish` 与 `unlist`。详见 [架构与创作者 CLI 指南](docs/ARCHITECTURE_AND_CLI.md)。
- **`clients/pc-tauri`**（⑤ PC 桌面旗舰端 · Tauri 2 `gamewars-desktop`）：
  - 注册异步流式协议 `gamewars-game`，提供四栏桌面旗舰界面（即刷即玩流 + 手柄/F11 全屏、20 GiB 缓存与永久存档管理、1 GiB 创作者分片自动匹配上传台、NAccount 一键浏览器登录与云同步）。
- **`clients/ios-ipados`**（① iPhone + ③ iPadOS 原生 Swift + SwiftUI 客户端）：
  - 单实例 `WKWebView` 环形复用池 + `WKURLSchemeHandler` 零拷贝供流 + `AVPlayer` 首帧就绪即销毁硬解码器。
- **`clients/android`**（② Android 手机 + ④ Android 平板原生 Kotlin + Jetpack Compose 客户端）：
  - 单实例 `WebView` 复用池 + `https://game.gamewars.local` VFS 流式拦截 + Media3 `ExoPlayer`。
- **`protocol/GAMEWARS_GAME_SPEC.md`、`sdk/gamewars-sdk.js`、`samples/`**：
  - 通用 `< 5 KB` `gamewars-sdk.js` 与两款实机爽点分片示例游戏（《浮空刃城：机械龙战》《夜港疾风：极限追击》）。

## 本地编译与测试

```powershell
# 运行 SDK、内置样本与桌面端 UI 单元测试
node --test sdk/tests/*.test.mjs clients/pc-tauri/tests/*.test.mjs

# 编译并测试全 Rust 工作区（gamewars-core, gamewars-ffi, gamewars-cli, gamewars-desktop）
cargo test --workspace

# 使用原生 Rust CLI 校验分片示例游戏
cargo run -p gamewars-cli -- verify --source .\samples\sky-blade-bastion
cargo run -p gamewars-cli -- verify --source .\samples\neon-drift-circuit
```
