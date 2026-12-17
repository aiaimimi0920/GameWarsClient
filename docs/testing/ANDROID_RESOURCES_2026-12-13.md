# Android 大资源与目录跳转实测（2026-12-13）

MuMu 0，Android 12 / x86_64，1080 × 1920，独立调试包 `com.yamiyu.gamewars.catalogfixture`，只访问本机回环夹具。基于 `1d1b9c3d1618ce1192afcf81dcbb1df5887d2d71` 加已有工作树修改，非洁净 HEAD。复现命令在 [Android README](../../clients/android/README.md)。

## 同输入对照

夹具返回 20 款云端作品，首项含 32 MiB 的 `probe.bin`（字节 0..255 循环）。每次启动新的仪器进程，先用 HEAD 确认读的是磁盘热缓存，再按 32 KiB 分批读完并计算 SHA-256。改前调用原 JNI 整帧和 `ByteArrayInputStream`，改后调用 WebView 同款 `VfsSource.open()`。这是应用进程内真实 JNI / Kotlin 数据路径，不含 Chromium 渲染器、视频解码或游戏启动时间。

| 三次热读的中位数 | 原整帧 | 每窗新建数组（中间版） | 最终复用首窗 |
|---|---:|---:|---:|
| 打开后 PSS 相对打开前增量（KiB） | 32,803 | 828 | 580 |
| 打开到读完期间的进程 RSS 历史峰值增量（KiB） | 64,048 | 32,076 | 0 |
| 取得可读流（ms） | 130.812 | 5.027 | 1.979 |
| 取得流 + 读完并更新摘要（ms） | 259.167 | 355.236 | 141.071 |
| 目录首尾跳转（ms） | 22.229 | 0.924 | 1.340 |

- PSS 用 `Debug.getPss()` 两点差，改前 32803 / 32195 / 32811 KiB，改后 588 / 556 / 580 KiB。`VmHWM` 为 `/proc/self/status` 进程历史峰值，改前增量 63716 / 64048 / 64116 KiB，改后 740 / 0 / 0 KiB。0 只表示未越过此前峰值，**不是零内存**。完整读耗时为各次 `openUs + readDigestUs` 之和再取中位数，不含中途 PSS 采样。
- 三组均读完 33554432 字节，SHA-256 为 `e09320c5b00b34bb704802136c599a95b3996332ba84d7c7f21112b6231b6bd0`。中间版每次新建 JNI 帧并解析元数据，读完整块反而变慢，因此最终改为校验后直接回填原数组。
- 跳转用实际 `GameWarsAndroidViewModel.jumpToGame`，每进程在主线程往返 `pub-probe-0` 和 `pub-probe-19` 共 7 次，先取各进程中位数，再取三轮中位数。改前 17.103 / 27.237 / 22.229 ms，改后 1.340 / 1.363 / 0.799 ms。不含 Compose 布局、网络异步完成和游戏首帧。主机有其他编译负载，三次不能作为通用性能保证。

## 实现与边界

- WebView 普通 GET 先向 Core 请求首窗，小文件一次返回；显式 Range 先用 HEAD 归一化。外部维持 200 / 206 / HEAD / 416 和 HTML 安全头。续读复用 256 KiB 正文窗口，按会话、ETag、长度和区间校验；撤销、失效及关闭不再返回新字节。预设 JSON 仍按完整文档解析。冷回源仍在 Rust 内取得整块，按有界长度预分配，清单校验和落盘共用同一不可变载荷的 SHA-256，不等同于全链路只用 256 KiB。
- 目录跳转在一次 Core 锁内按发布 ID 定位，失效点击不会退出当前局；同款保留用户选段，切换作品只为目标入队预热。发现列表按发布 ID 懒加载。白名单内置样例通过 Media3 直读 APK assets，不再额外复制到 `cache/gamewars_clips`，不主动清理旧缓存。
- 最终包实际在发现页搜索 `19`、看高光、核对目标标题、进入机械龙战场并返回。该路径是实际 Compose / WebView 操作；32 MiB 夹具由仪器单独读取，并非游戏自带资源。未替换色块短片，也未测真机帧率、功耗、长期泄漏或其他平台内存。
- 最终包完整执行 `verify-catalog-mumu.py`，`catalog/result.json` 记录 `completed=true`、`remainingOnly=false`、23 份界面回执。覆盖内置短片和清屏秒玩、正常远端、503、真实读超时、畸形响应、真空目录、重启及 410 下架。内置短片画面可见，旧 `cache/gamewars_clips` 的三份文件大小与修改时间未变。夹具写请求 0，原应用两份游客存档 SHA-256 前后一致，样例开关恢复为 `true`。

## 构建与回执

- 基线 APK SHA-256：`7CC720486206B802924ACF623C513B2E0070E0FEC01E3E2457B7FF9860B3D849`。最终 APK：`BA7531C440AC9BA3DBFDF6779581BB3762BA7D38912BE740E49D0987871AB7FA`，已与 MuMu 安装路径摘要比对。仪器 APK：`D91AA0B333F3E9EFF3CC7923AAE4BF5D164AF093B48A02BA726465E0B2CA97D5`。
- `cargo test --workspace --offline` 20 项、桌面与 SDK 的 Node 36 项通过；双 ABI JNI 与独立 APK / 仪器 APK 构建通过。改动 Rust 文件定向格式检查通过；`cargo fmt --all --check` 仍报告其他 8 个文件的既有格式差异。
- 本机可丢弃证据：`C:/Users/Public/nas_home/AI/GameEditor/linshi/gamewars-perf-20261213-0620` 下的 `before-*.log`、`window-*.log`、`after-*.log`、`ui/final-*`。独立验收包不用于分发。
