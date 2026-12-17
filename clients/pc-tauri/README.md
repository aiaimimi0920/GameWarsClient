# GameWars PC 桌面旗舰端（`clients/pc-tauri` · Tauri 2）

PC 桌面端是 GameWars 五端矩阵中的全功能旗舰端（Windows `WebView2` / macOS `WKWebView`），直接内嵌 Rust `gamewars-core` 引擎。

## 代码结构

- `src-tauri/src/protocol.rs`：注册异步自定义协议 `gamewars-game`（Windows WebView2 `http://gamewars-game.localhost/<pubId>/<path>` / macOS `gamewars-game://localhost/<pubId>/<path>`），零拷贝直连 `GameWarsEngine::vfs_resolve`（支持 `200` 与 HTTP `Range` `206 Partial Content`）。
- `src-tauri/src/commands.rs`：21 项 Tauri IPC 命令（两态状态机控制、开玩态 I/O 熔断、20 GiB LRU 缓存配额调整与冷块清理、物理分仓永久存档读写、NAccount S256 PKCE 挑战、1 GiB 分片目录校验打包与 `missingBlobs` 差量去重上传）。
- `src-tauri/src/lib.rs` & `main.rs`：启动时自动挂载本地 `samples/` 样板游戏并初始化 `20 GiB` 本地内容寻址缓存仓。
- `ui/index.html`、`ui/styles.css`、`ui/app.js`：炭墨底 + 信号酸柠黄（`#d9ff38`）四栏桌面旗舰界面，支持 `F11` 独占全屏、物理键鼠快捷键与 Xbox/DualSense 手柄轮询。

## 编译与运行

```powershell
cargo build -p gamewars-desktop
.\target\debug\gamewars-desktop.exe
```

## 资源消耗回归检查

- 手柄仅在已连接、窗口可见且位于首页时逐帧采样；连接/断开及可见性事件负责唤醒或停止。连接提示只在内容变化时写入 DOM。
- 共享核心预热命中磁盘缓存时只检查文件元数据，不再整块读取后丢弃；切卡或进入开玩态后，旧批次不再启动剩余请求。已开始的同步回源不会被强制中断。

```powershell
node --test clients/pc-tauri/tests/*.test.mjs sdk/tests/*.test.mjs
cargo test --workspace
```

核心夹具验证 4 MiB 已缓存块连续预热三次的载荷读取量从 12 MiB 降为 0，另覆盖缓存缺失/截断回源、完整性校验及旧批次取消。手柄测试使用模拟事件与帧调度，不能替代实体手柄、WebView2 或真机耗电测量。

### 10 轮资源优化验收记录

以下命令从仓库根目录执行。按本次任务最终统一回归回执，JavaScript **24 项通过、0 失败**，Rust 工作区 **15 项通过**；此处记录已有结果，文档收尾未重复编译。

| 轮次 | 优化范围 | 回归证据 |
| --- | --- | --- |
| R1 | 相同显示数据不重建 DOM，切片切换复用按钮 | `feed-resources.test.mjs`：100 次相同快照不增加节点替换，变化和清空仍生效 |
| R2 | 避免重复播放调用，隔离旧播放请求的迟到失败 | `feed-resources.test.mjs`：重复显示只播放一次，暂停后可恢复 |
| R3 | 预热 IPC 单请求在途，快速切卡合并待处理意图 | `feed-resources.test.mjs`：100 次切换在当前请求后仅追加一次预热 |
| R4 | 首帧通知去重，失败后允许重试 | `play-bridge-resources.test.mjs`：重复 ready 不重复调用原生接口 |
| R5 | 生命周期消息去重，初始化完成后补发最新状态 | `play-bridge-resources.test.mjs`：初始化期间 pause 不丢失，隐藏窗口保持暂停 |
| R6 | 卸载取消预设请求并清理看门狗 | `play-bridge-resources.test.mjs`：AbortSignal 已取消、定时器归零，不误退出新会话 |
| R7 | 已有打包块使用 64 KiB 固定缓冲校验，同哈希目标不重复校验 | `packager_resource_tests.rs`：有界读取、截断及错误内容拒绝，损坏块重新打包恢复 |
| R8 | 可信清单已知长度时，非法冷 Range 提前拒绝 | `vfs_resource_tests.rs`：不创建回源任务、不写缓存；缓存命中仍使用实际大小 |
| R9 | SDK 初始化失败或卸载时回收端口、定时器及待处理请求 | `sdk/tests/resources.test.mjs`：发送失败、超时、初始化中卸载及存档中卸载 |
| R10 | SDK 向迟注册监听器补发暂停状态，样例暂停时不运行帧循环 | `sdk/tests/sample-lifecycle.test.mjs`：两款样例三个爽点切片暂停无帧任务、恢复单循环、首帧只通知一次；两份样例 SDK 与主 SDK 一致 |

验证边界：JavaScript 测试使用 Node VM、模拟 DOM/Canvas/桥接与帧调度，不等于真实 WebView 或实体设备验收；未测量整机 CPU、GPU、内存峰值或耗电下降百分比。已启动的同步 Rust 回源仍不能强制中断。前次全仓 `cargo fmt --all --check` 存在未涉及文件的格式差异，未扩散修改。本次未升级依赖、改版本号、提交、推送或发布安装包。
