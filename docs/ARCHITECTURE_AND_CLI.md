# GameWarsClient 跨五端架构与 `gamewars-cli` 创作者工作流

本文档说明 `GameWarsClient v0.9.0` 的五端核心状态流转、NAccount 原生 OAuth2 `S256` PKCE 登录回路，以及 `gamewars-cli` 创作者从本地校验到上架发布的全流程命令。

## 1. 五端共享核心引擎（`gamewars-core`）

1. **两态零抢占状态机**：
   - **Feed 预热态**：主界面仅播放 `10.0s–15.0s` H.264 实机短片；后台 `ZeroStutterScheduler` 以 `P1` 优先级静默将当前爽点的 `entry`、`bootFiles`、`presetPath` 与 `preloadFiles`（去重 `<= 25 MiB`）写入磁盘内容寻址 LRU 仓。
   - **Play 独占态**：玩家点击「秒玩此爽点」后，`play_io_circuit_breaker` 立即熔断全部后台预取并将当前游戏块设为 `Pinned`；容器收到游戏 `gamewars:ready` 首帧信号后零黑屏切入画布并释放底层视频解码器。
2. **账户分仓与 CAS 云存档**：
   - 本地永久存档位于 `saves/<sha256(origin + principal)>/`，与可随时清理的 `blobs/` LRU 缓存物理隔离。
   - 切换 NAccount 账号、退出登录或变更 API 网关时，自动递增 `auth_generation` 并原子撤销旧局票据，在途迟到请求一律以 `SessionRevoked` 丢弃，绝不跨账号串档。

## 2. NAccount 原生 PKCE 登录回路

- **公开 Client ID（`GameWars Native`）**：`2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB`
- **桌面端与 CLI 回环地址**：`http://127.0.0.1:43821/oauth/callback`（由 `LoopbackOAuthListener` 仅在单次登录窗口期内绑定 `127.0.0.1`，忽略浏览器空预连接与 `/favicon.ico`，捕获首个 `/oauth/callback` 后立即关闭套接字）
- **移动与平板端自定义 Scheme**：`gamewars://oauth/callback`

## 3. `gamewars-cli` 创作者命令参考

默认连接正式网关 `https://gamewars.aiaimimi.com` 与认证中心 `https://auth.aiaimimi.com`；会话凭据保存在本机用户目录 `GameWarsCli/session.json`（或通过环境变量 `GAMEWARS_TOKEN` 注入，无需在命令行明文传递令牌）：

```powershell
# 1. 本地校验分片清单、25 MiB 首跳预算与 10–15s MP4 实机短片时长
gamewars-cli verify --source .\samples\sky-blade-bastion

# 2. 导出本地内容寻址分块包（可选）
gamewars-cli pack --source .\samples\sky-blade-bastion --out C:\Users\Public\linshi\sky-bundle

# 3. 一键唤起系统浏览器登录 NAccount 并保存本地创作者会话
gamewars-cli login
gamewars-cli whoami

# 4. 自动按 gamewars.game.json 的 slug 匹配（或首次自动创建）游戏，仅差量上传服务端缺失分块并提审
gamewars-cli upload --source .\samples\sky-blade-bastion --label v1.0.0

# 5. 查看名下游戏与版本审核状态
gamewars-cli games
gamewars-cli versions --game-id <game_uuid>

# 6. 独立审核通过后正式上架至 GameWars 首页流，或按需即时下架
gamewars-cli publish --version-id <version_uuid> --rev <version_revision>
gamewars-cli unlist  --publication-id <publication_uuid> --rev <publication_revision>

# 7. 清除本机 CLI 登录会话
gamewars-cli logout
```
