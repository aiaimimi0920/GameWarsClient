# Boss 击破与波次推进验收（2026-12-11）

## 结论与范围

本轮单独修复 `USABILITY_2026-12-11.md` 的 U3：浮游炮击杀后 Boss 停留在零血量、不执行波次推进。未混入短片重录、赛车玩法、目录架构或社交功能改动。

- 先用原始 `game.js` 复现：低血量浮游炮致命命中后仍为 `HP 0`；真实 2200 HP 预设在有界帧数内无法推进。
- 修复后近战与浮游炮共用击破结算，单次奖励仍为 1500；切波恢复目标血量，清除双方旧子弹并重置发弹计时。
- HUD 常驻显示当前波次，短暂提示消失后仍能确认推进结果。
- Android 样例缓存标记从 `v5` 升为 `v6`，使已安装应用导入更新后的脚本；不删除块仓或存档。

## 自动回归

命令：

```powershell
node --test sdk/tests/sample-combat.test.mjs sdk/tests/sample-lifecycle.test.mjs sdk/tests/resources.test.mjs
```

**14 项全部通过**，其中新增 4 项战斗回归：

1. 浮游炮非致命命中保持原伤害 22 与计分 35，不提前推进。
2. 致命齐射只奖励一次，清除旧波友方/敌方子弹；新波计时重新开始，停手后不继续扣血或刷分。
3. 双刀致命命中保持原计分与击破奖励，同样只结算一次。
4. 实际 2200 HP 浮游炮预设连续推进两波，战绩为 10000，停手后保持。

测试通过原始游戏脚本、真实固定步长循环与输入回调运行，DOM/画布/宿主是测试替身，没有改写或导出产品内部状态。低血量夹具只用于精确检验单次结算；真实预设另测，不以低血量用例代替实机。

Android `:app:assembleDebug -PgamewarsCatalogFixture=true --max-workers=3` 成功，Python/Node 脚本语法检查及 `git diff --check` 通过。本轮未改 Rust，复用上一阶段已构建、已验的双 ABI JNI，不重复 Cargo 构建。

## MuMu 游客实际验收

使用 `com.yamiyu.gamewars.catalogfixture` 独立包及本机 `empty` 目录夹具，未替换原包。测试实际经过 Compose、JNI、WebView 和打包样例，使用触控按钮，不读取或修改 WebView 内部战斗状态。

| 路径 | 实际结果 |
|---|---|
| 游客身份 | 主页显示“本地访客玩家”、`guest` |
| 更新安装后的样例 | 已导入 `game.js` 的 SHA-256 与当前仓库相同，证明不是旧样例缓存 |
| 浮游炮第 1 → 2 波 | 战绩 5000；画布新目标 `HP 2200/2200` |
| 浮游炮第 2 → 3 波 | 战绩 10000；画布新目标 `HP 2200/2200` |
| 浮游炮停手 | 两次检查波次和战绩均稳定，无零血量目标继续刷分 |
| 双刀第 2 → 3 波 | 正常推进，停手后的战绩为 9102，保持稳定 |
| 返回路径 | 两种装备均成功返回信息流，空云端目录下两款样例仍可见 |

浮游炮测试位置约为游戏坐标 `x=500, y=575`，在 Boss 所有位置的近战范围之外，因此击破来自浮游炮而不是近战。双刀测试一批触控可能在切波后继续造成合法伤害，截图中第 3 波为 `HP 1590/1800`；精确一次结算及切波瞬间满血由自动回归验证，不把这张截图描述为满血。

完整脚本退出码为 0，`final/result.json` 中 `completed=true`，共 11 个截图/XML 检查点。

## 版本与存档保护

- 基线 HEAD：`1d1b9c3d1618ce1192afcf81dcbb1df5887d2d71`，加此前工作树修改与本轮修复；不是洁净 HEAD 构建。
- APK：`clients/android/app/build/outputs/apk/debug/app-debug.apk`。
- APK SHA-256：`1F5345FF2381BC11A384B1F5F55EBED130BCD8BE26B00B5C83B1EB090D84F678`。
- `samples/sky-blade-bastion/game.js` SHA-256：`e4df3ab66e04c4e81796512ba25f2127b50dffa8292cba3e38eb14b78557a3d1`，已与模拟器导入副本核对。
- 原应用 `com.yamiyu.gamewars` 未覆盖安装、未卸载、未清数据。

原应用两份游客存档前后摘要相同：

| 文件 | SHA-256 |
|---|---|
| `game-sky-blade-bastion/progress.json` | `85f3cdcc0424556419d2d6075374e8dcbd4d51b1844f3b8aec1311679099e5af` |
| `game-neon-drift-circuit/best-run.json` | `f3070e8fd8419a09117ec374fa3f18fa67f811b43255023960c0690ebe48d9d9` |

未点击保存、清缓存或登录。只读夹具记录写请求为 0；未写线上、提交、推送、发布或修改兄弟仓库。

## 证据与收尾

可丢弃证据目录为 `C:/Users/Public/nas_home/AI/GameEditor/linshi/gamewars-boss-20261211/final`：

- `03-projectile-wave2-settled.png`、`04-projectile-wave3-settled.png`：两次浮游炮推进与新目标满血。
- `07-melee-wave3-settled.png`、`08-melee-returned.png`：双刀推进和返回。
- `result.json`、`original-saves-before.txt`、`original-saves-after.txt`、`cleanup.json`：完成、存档与收尾回执。

本轮 Node 夹具 PID `33144` 已核身份后停止，`tcp:18765` 的 `adb reverse` 已移除；独立验收包保留。长期脚本保存在 `clients/android/scripts/verify-boss-mumu.py`，自动战斗回归保存在 `sdk/tests/sample-combat.test.mjs`。

剩余体验问题仍按原报告保留：实机短片替换、赛车短局目标和收益/风险、手机战场可读性及玩家文案。本轮不宣称它们已优化，也不是五端或正式发布验收。
