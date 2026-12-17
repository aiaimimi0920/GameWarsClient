# 赛车短局与操作收益验收（2026-12-11）

## 结论与范围

本轮修复 `USABILITY_2026-12-11.md` 的 U4：赛车无人操作自动涨分、氮气耗尽点击即补满、没有短局结算。未继续修改 Boss、目录架构、社交功能或短片素材。

- 修改前的脚本回归复现：无输入 10 秒得 3924 分；耗尽氮气后点击又变回两管；历史纪录 27864 被当作起始分，首帧变为 27882。
- 爽点模式增加 30 秒 / 1800m 目标；完整模式为 30 秒 / 1200m。冲线、车况耗尽或超时都会结算并停帧，驾驶按钮禁用，可点“再来一局”。
- 取消开局氮气、单纯前进和对手回收的自动得分。按住方向且实际转向、车在赛道内且未受伤才算有效漂移；累计 2.5 秒补一管氮气，上限三管，空管点击只说明原因。
- 三格车况；撞车或护栏扣一格、扣 150 分（不低于 0），打断氮气与集气，并减速、保护 1.2 秒。对手经过玩家深度时使用扫过检测，接近速度下调以留出避让时间。
- 本局从 0 分开始，历史最佳独立显示；读档不替换正在进行的积分。手动保存取历史最佳与本局最大值，保持 `best-run` / `bestScore` 格式；结算和重开不自动保存。
- Android 样例标记从 `v6` 更新为 `v7`，重新导入打包样例，不清除 `gamewars_core` 存档。

## 自动回归

```powershell
node --test sdk/tests/race-round.test.mjs sdk/tests/sample-combat.test.mjs sdk/tests/sample-lifecycle.test.mjs sdk/tests/resources.test.mjs
```

**22/22 通过**，其中新增 8 项赛车回归覆盖：无操作不涨分、空氮气不回填、旧纪录隔离与保存兼容、有效漂移集气上限、护栏损毁/冻结/重开、车辆碰撞保护、成功冲线、暂停与超时。

测试运行原始 `game.js`，以 DOM/Canvas/宿主替身驱动真实固定步长循环和输入回调，不改写或导出产品内部状态。成功/超时边界使用受控速度及直道，不能代替真实预设；标准预设的 MuMu 冲线结果见下表。

`node --check`、Python AST 语法检查、UTF-8 无 BOM 与 `git diff --check` 通过。独立 APK 的 `:app:assembleDebug -PgamewarsCatalogFixture=true --max-workers=3` 构建成功；本轮未改 Rust，复用前阶段已验双 ABI JNI。

## MuMu 游客实际验收

使用 `com.yamiyu.gamewars.catalogfixture` 独立包及本机空目录夹具，经过真实 Compose、JNI、WebView 和打包样例。车辆避让使用截图颜色识别与 Android 触控，不读取 WebView 内部状态、不改装备、血量、计时、随机种子或赛道。

| 路径 | 实际结果 |
|---|---|
| 游客身份与资源 | 主页显示 `guest`；导入的三个赛车资源 SHA-256 均与源码一致 |
| 无输入短局 | 11.2 秒行驶 763m 后损毁；本局 0 分、车况 0/3 |
| 持续向右撞护栏 | 3.0 秒行驶 149m 后损毁；车况 0/3 |
| 结算冻结 | 间隔后分数、结果、距离、时间和车况均保持不变 |
| 标准爽点预设冲线 | 第一次视觉驾驶尝试成功；46 次方向触控，24.6 秒到达 1800m，1177 分、车况 3/3 |
| 成功后重开 | 截图显示本局 0 分、车况 3/3、三管氮气和开局加速，最佳保留 1177 分 |
| 返回 | 重开后通过可见胶囊返回信息流 |
| 存档与网络 | 原应用两份存档 SHA-256 前后相同；夹具写请求 0 |

第一次验收脚本直接取分数字段导致 `StopIteration`，未保存当时 UI，不能据此判定产品失败原因。后续只读检查已看到真实结算；脚本改为有界等待完整结算字段，超时保存 XML/截图并明确失败，重跑退出码 0，`retest-1/result.json` 中 `completed=true`。

MuMu 结果不是手机真机、多指、横屏、平板或其他平台验收；完整模式未做 MuMu 实操，氮气耗尽和集气边界由自动用例覆盖。未量化帧率/功耗，也不宣称原有色块短片已经替换为实机录屏。

## 版本与存档保护

- 基线 HEAD：`1d1b9c3d1618ce1192afcf81dcbb1df5887d2d71`，加既有工作树修改与本轮修复，非洁净 HEAD 构建。
- APK：`clients/android/app/build/outputs/apk/debug/app-debug.apk`。
- APK SHA-256：`7CC720486206B802924ACF623C513B2E0070E0FEC01E3E2457B7FF9860B3D849`。
- 赛车 `game.js` SHA-256：`85201382f69fb8193ecda37040d1508f4eb454c6346cbcec1482d5ab90f15f35`。
- `game.css` SHA-256：`94661adacd2a69e48034303b9bb3d550b844f7a3eb903cb36ce8006a00559d4c`。
- `index.html` SHA-256：`7ec1b2550286c8db6f28d3ce955c7a35ca55fe7457e02fae878018a5d5b29610`。

原应用 `com.yamiyu.gamewars` 未覆盖安装、未卸载、未清数据；未点击保存或登录。两份原存档前后摘要：

| 文件 | SHA-256 |
|---|---|
| `game-sky-blade-bastion/progress.json` | `85f3cdcc0424556419d2d6075374e8dcbd4d51b1844f3b8aec1311679099e5af` |
| `game-neon-drift-circuit/best-run.json` | `f3070e8fd8419a09117ec374fa3f18fa67f811b43255023960c0690ebe48d9d9` |

未提交、推送、发布、线上写入或修改兄弟仓库。

## 证据与收尾

可丢弃证据根目录：`C:/Users/Public/nas_home/AI/GameEditor/linshi/gamewars-race-20261211`。本次通过记录在 `retest-1/`：

- `02-idle-result.png/.xml`：无人操作零得分。
- `03-wall-failure.png/.xml`、`04-frozen-result.png/.xml`：损毁与结算冻结。
- `05-drive-1.png/.xml`：实际标准预设冲线。
- `06-restarted.png`：人工核图确认重开恢复装备、本局归零、最佳保留。
- `07-returned.png/.xml`：返回信息流。
- `result.json`、`original-saves-before.txt`、`original-saves-after.txt`：完成与保护回执。

本轮夹具 Node PID `45568` 核对命令身份后停止，移除 `tcp:18765` 的单条 `adb reverse`；根目录 `cleanup.json` 保存收尾回执。独立验收包保留，不分发。长期回归保存在 `sdk/tests/race-round.test.mjs` 与 `clients/android/scripts/verify-race-mumu.py`。
