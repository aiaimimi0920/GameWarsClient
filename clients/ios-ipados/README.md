# GameWars iOS（iPhone）与 iPadOS 原生客户端（`clients/ios-ipados` · Swift / SwiftUI）

本工程同时覆盖 **① iPhone（iOS 16+）** 与 **③ iPad（iPadOS 16+）**，遵循纯粹游戏消费端合规切分（不含任何桌面 `.exe` 或 Loom 扩展下载入口）。

## 代码结构

- `Package.swift`、`project.yml`、`PrivacyInfo.xcprivacy`：SwiftPM 包定义、XcodeGen 工程配置与 Apple 隐私清单。
- `Sources/CGameWarsCore/include/gamewars_core.h` & `module.modulemap`：与 `crates/gamewars-ffi` 逐符号对应的 C-ABI 模块。
- `Sources/GameWarsKit/GameWarsModels.swift` & `GameWarsCoreSession.swift`：线程安全的 Swift 引擎封装（默认 `4 GiB` 内容寻址 LRU 块缓存 + Keychain 令牌持久化）。
- `Sources/GameWarsKit/GameWarsWebRuntime.swift`：**全局唯一 `WKWebView` 环形复用池** + `WKURLSchemeHandler`（服务 `gamewars-game://localhost/<pubId>/<path>`，支持 HTTP `206` Range）+ `WKScriptMessageHandler`（`gamewars-bridge-v1`）。
- `Sources/GameWarsKit/GameWarsAppleAppModel.swift`：`AVPlayer` 短片循环、首帧 `gamewars:ready` 零黑屏释放 `AVPlayerItem` 硬解码器、`GCController` 蓝牙手柄监听与 `ASWebAuthenticationSession` S256 PKCE 登录。
- `Sources/GameWarsApp/GameWarsAppleApp.swift`：自适应双形态视图——`compact`（iPhone 竖屏四栏沉浸流）与 `regular`（iPadOS 大画布主舞台 + 右侧窄控制轨，开玩态收起侧轨）+ 左边缘垂直悬浮胶囊与违规爽点举报面板。

## 在 macOS 构建 `.xcframework` 与 Xcode 工程

```bash
./clients/ios-ipados/scripts/build-xcframework.sh
cd clients/ios-ipados && xcodegen generate
```
