# GameWarsClient 客户端与分片游戏引擎仓库开发规则

`GameWarsClient` 是独立 Git 仓库（`C:\Users\Public\Project\GameWarsClient`），承载五端“刷一下换个游戏 + 爽点直达秒玩”客户端架构、通用分片游戏 SDK 与创作者 CLI，与云端服务仓库 `GameWarsServer`（`https://gamewars.aiaimimi.com`）协同：

1. **五端定位切分**：
   - 移动与平板四端（iPhone / Android 手机 / iPadOS / Android 平板）：纯粹的游玩消费端（信息流短片 + 秒开容器 + 游廊发现 + 账号与云存档），严禁混入桌面 `.exe` 或 Loom 扩展下载安装链路。
   - PC 桌面旗舰端（Windows / macOS，基于 Tauri 2）与 `gamewars-cli`：完整游玩体验 + 创作者 1 GiB 分片游戏校验、打包、自动匹配/登记游戏与差量去重分块上传。
2. **爽点直达硬门槛**：
   - 所有上架游戏必须包含 `gamewars.game.json` 与 `1–3` 个 `climaxSlices`（爽点切片），并接入 `gamewars-sdk.js`。
   - 从爽点短片点击“秒玩”时，游戏必须跳过主菜单与前期冗长教学，在第 1 帧直接载入短片对应场景与承诺装备（`presetPath`），严禁货不对板或植入无关内容。
3. **零卡顿两态架构与账号安全隔离**：
   - 信息流态（Feed Mode）仅运行 `10–15s` H.264 实机短片，0 WebGL 实例、0 手势冲突。
   - 开玩态（Play Mode）暂停并释放后台视频解码与预取带宽，100% 触控交还游戏画布，仅保留极小边缘悬浮胶囊用于一键退回短片流或切至下一款。
   - 原生身份认证统一对接 `https://auth.aiaimimi.com`（NAccount OAuth2 `S256` PKCE，`127.0.0.1:43821/oauth/callback` 或 `gamewars://oauth/callback`），不同账号与访客的本地永久存档仓物理隔离。
4. **工程规范**：
   - 所有文本文件采用 UTF-8 无 BOM；文档与说明使用简体中文。
   - `crates/gamewars-core` 保持跨五端 FFI 友好的纯 Rust 核心实现，修改后须通过 `cargo test --workspace` 与 Node.js SDK/UI 测试。
   - 未经用户明确授权，不擅自提交、推送、发布客户端安装包或修改兄弟仓库。


## 本地开发提速

- 按 gamewars-core、FFI、CLI、PC Tauri 或对应 SDK/UI 层定位范围，先复用相关素材/测试结果、批量读取和完成同一功能切片。纯 Rust 核心内循环优先 `cargo test -p gamewars-core` 等实际受影响包；不默认重编全部 Tauri 客户端、重复 1 GiB 样本打包/上传或全平台安装包。保持持久 Cargo 缓存及串行重型构建。
- 完成切片后仍执行现有 `cargo test --workspace` 与 Node.js SDK/UI 测试，以及影响的真实客户端验证。正式包、跨平台验收、爽点直达和账号隔离门槛不得减少；无行为变化的中间文档或格式调整不重复运行整套门禁。准确说明未做的真实运行验证。
