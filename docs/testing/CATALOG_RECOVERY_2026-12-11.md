# Android 目录恢复与空态验收（2026-12-11）

## 结论与边界

本轮修复并通过 MuMu 游客模式目录回归，收口此前 `USABILITY_2026-12-11.md` 的 U1：联网空目录误清内置样例、无目标秒玩无反馈及残留旧视频。

- 只修目录与开玩入口，不修改 Boss 击杀、游戏玩法或样例短片。
- 使用真实 Compose → JNI → Rust → WebView 路径；目录和远端资源来自本机只读 HTTP 夹具，不冒充生产服务验收。
- 安装的是独立验收包 `com.yamiyu.gamewars.catalogfixture`（「GameWars 目录验收」）。原包 `com.yamiyu.gamewars` 未覆盖安装、未卸载、未清数据。
- 未登录、未点击保存或清缓存，未执行线上写入、提交、推送或发布，未修改兄弟仓库。
- 本轮不改变旧易用性报告中短片内容、Boss 击杀及其他体验问题的结论。

## 实现契约

1. **合法空目录**：远端条目被替换为空，但显式导入的本地样例独立保留；显示“云端目录暂无游戏”，不伪装成网络错误。
2. **超时、HTTP 错误或坏数据**：不提交失败响应，不清除当前目录，显示请求失败原因。非法条目、重复发布 ID 或伪造 `local-` 前缀整页拒绝，不能静默过滤成空目录。
3. **明确下架/撤销**：资源请求的 `410` 撤销作品及活动票据，并显示“该游戏已下线或被撤销”；不能从旧块缓存或后续空响应恢复该远端作品。
4. **没有可玩项**：首页显示原因和刷新入口，清空旧视频；手机隐藏秒玩按钮，平板禁用对应按钮。防御性开玩入口同样检查目标并反馈，不报告伪成功。
5. **目录与点击一致性**：Android 使用 native 返回的实际目录；首页、清屏、选段、发现和游廊按发布 ID 定位，不拿刷新前的索引启动其他游戏。
6. **竞态保护**：开玩期间拒绝目录同步，迟到目录响应不能打断新局；开玩代际与目录代际分别检查，不吞掉在途资源请求返回的真实 `410`。

## 被测版本和环境

- 日期按 Asia/Shanghai 记录；MuMu `127.0.0.1:16384`，手机布局，1080 × 1920。
- 基线 HEAD：`1d1b9c3d1618ce1192afcf81dcbb1df5887d2d71`。
- 被测源码是该 HEAD 加工作树修改，包含此前已有社交/清屏改动与本轮修复；不能仅凭 HEAD 重建此包。
- APK：`clients/android/app/build/outputs/apk/debug/app-debug.apk`，0.1.0 / versionCode 1。
- APK SHA-256：`0763AC24CD1FBA576FBA3FCAFF844654D8AD56F61AFA874BEBA0B49F8A79CC54`。
- 显式构建参数：`-PgamewarsCatalogFixture=true`；固定 origin 为 `http://127.0.0.1:18765`，明文网络例外只对该测试构建的回环地址开放。
- 普通配置仍为原包名、`CATALOG_FIXTURE=false` 和禁止明文网络，不读取样例测试开关。

## 本地验证结果

| 检查 | 结果与口径 |
|---|---|
| `cargo test -p gamewars-core` | 17 项通过；含目录空/正常/错误、重启存档保留、撤销及两类在途竞态回归 |
| 双 ABI JNI release 构建 | `arm64-v8a`、`x86_64` 均成功 |
| Android 编译 | 普通配置 Kotlin 编译与配置隔离核对通过；最终独立验收 APK 构建、安装成功 |
| 修改 Rust 文件定向格式检查 | 通过 |
| Node/Python 验收脚本语法检查 | 通过 |
| `git diff --check` | 通过 |
| `cargo fmt --all --check` | 未通过：现有 PC、CLI、saves、旧测试和 FFI 等工作树格式偏差；未顺手格式化无关内容 |

### MuMu 完整矩阵

最终 `final/result.json` 为 `completed=true`、`remainingOnly=false`，脚本退出码为 0，记录 23 个截图/XML 检查点；另补查游客主页。

| 场景 | 实际结果 | 证据前缀 |
|---|---|---|
| 空目录 + 两款内置样例 | 冷启动、刷新、进程重启后均保留样例 | `01`、`03`、`04` |
| 清屏样例秒玩 | 看见真实游戏 HUD 和画布；返回后仍在清屏信息流 | `02-*-playing`、`02-*-returned` |
| 正常目录 + 内置样例 | 一款模拟云端游戏与两款本地样例共存；云端游戏实际进入并返回 | `05`、`06` |
| HTTP 503、真实读超时、畸形 JSON | 分别显示请求失败并保留当前可玩目录 | `08`、`09`、`10` |
| 正常目录转空目录 | 只移除远端条目，保留两款内置样例 | `11` |
| 关闭测试样例后的真正空态 | 无秒玩按钮，显示原因及刷新；物理 Enter 不进入游戏；刷新与重启维持正确空态 | `12`、`13`、`14` |
| 无样例时恢复正常目录 | 真实秒玩进入并返回；重启再次同步后可用 | `15`、`16` |
| 无样例时正常转空 | 清掉旧视频，恢复无目标空态 | `17` |
| 空态请求错误 | 显示请求失败原因，不显示误导性的成功提示 | `18` |
| 明确 `410` 下架 | 退出失效开玩，显示下架原因且移除秒玩；随后空页不能恢复作品 | `19`、`20` |
| 恢复样例与游客身份 | 两款样例重新可见；主页显示“本地访客玩家”和 `guest` | `21`、`22-guest-profile` |

超时检查点的实际错误包含 `timed out reading response`，不是沿用上一步 503 文案。自动脚本先等待刷新按钮恢复，再判定新结果。

赛车混排第三项另作截图补验：`07-racing-inspect.png` 显示真实赛车场景、装备和 HUD，点击返回后 `07-racing-returned.png` 回到对应短片。持续变化的赛车 HUD 曾使 `uiautomator dump` 报 `ERROR: could not get idle state.`，因此这一路径不计为自动 XML 用例通过，也未为迁就工具改动游戏。

## 原存档保护

原应用两份游客存档在矩阵前、矩阵后及最终补查时的 SHA-256 均相同：

| 原应用相对路径 | SHA-256 |
|---|---|
| `files/gamewars_core/saves/guest/game-sky-blade-bastion/progress.json` | `85f3cdcc0424556419d2d6075374e8dcbd4d51b1844f3b8aec1311679099e5af` |
| `files/gamewars_core/saves/guest/game-neon-drift-circuit/best-run.json` | `f3070e8fd8419a09117ec374fa3f18fa67f811b43255023960c0690ebe48d9d9` |

关闭样例只写独立测试包自身的 `files/catalog-fixture-samples` 开关，不删除块仓、偏好或存档。核心回归另验证写入测试临时存档后，目录刷新和引擎重启不改变内容、revision 和摘要。

## 证据、复现与收尾

- 可丢弃原始证据目录：`C:/Users/Public/nas_home/AI/GameEditor/linshi/gamewars-catalog-20261211`。最终矩阵以 `final/` 为准，不以早轮不完整结果替代。
- 关键回执：`final/result.json`、`original-saves-before.txt`、`original-saves-after.txt`、`original-saves-final.txt`、`cleanup.json`。
- 矩阵完成时夹具计数：94 次 GET/HEAD 类请求，写请求 0；收尾查询后为 96 次，写请求仍为 0。服务拒绝全部 HTTP 写方法。
- 本轮 Node 夹具进程 PID `24408` 已核身份后停止；仅移除本轮 `tcp:18765` 的 `adb reverse`。独立测试包保留，原应用不动。
- 长效夹具和测试脚本保存在 `clients/android/scripts/`；构建和复现步骤见 `clients/android/README.md` 的“目录空态与本机 MuMu 回归”。
- 未验范围：生产目录与真实账号闭环、实体手机/平板/iOS/PC、正式安装包发布。Boss 击杀问题留待下一阶段。
