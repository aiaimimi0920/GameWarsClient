# GameWars 分片秒玩游戏规范（`gamewars.game.json` v1）

## 1. 设计目标与上架硬性准入

1. **整包上限与首跳秒开分离**：
   - 单款游戏整包总容量上限为 **1 GiB（`1,073,741,824` bytes）**，单文件块不超过 **32 MiB（`33,554,432` bytes）**，文件总数不超过 `512`。
   - 任意爽点切片的 `unique(bootFiles + slice.preloadFiles)` 去重总大小不得超过 **25 MiB（`26,214,400` bytes）**，确保点击“秒玩”后 1 秒内就地进入可交互第 1 帧，后续关卡资产通过流式虚拟文件系统按需读取。
2. **爽点切片强制适配**：
   - 每款上架游戏必须声明 `1–3` 个 `climaxSlices`，每段实机 H.264 `.mp4` 短片时长严格介于 **`10.0s–15.0s`（`10,000–15,000` ms）**。
   - 当宿主以 `{ mode: "slice", sliceId }` 启动游戏时，游戏必须在 `T=0s` 直接载入该爽点对应的战斗/关卡场景与 `loadoutTags` 承诺的武器、载具或技能状态，跳过标题页、开场动画与前期养成教学。
   - **反买量欺诈红线**：严禁上传非实机 CG 冒充爽点，严禁点击进入后退回第 1 关新手村或植入无关弹窗/诱导内容；独立审核员通过并排核验台逐个勾选全部 `climaxSlices` 后方可批准发布。

## 2. `gamewars.game.json` 结构示例

```json
{
  "schemaVersion": 1,
  "slug": "sky-blade-bastion",
  "title": "浮空刃城：机械龙战",
  "summary": "高空浮岛高速斩击与激光弹幕 Boss 战，支持双爽点满配直达。",
  "orientation": "landscape",
  "controls": ["touch", "keyboard", "gamepad"],
  "entry": "index.html",
  "bootFiles": ["index.html", "gamewars-sdk.js", "game.js"],
  "overviewClip": {
    "title": "世界观与全章节概览",
    "clipPath": "clips/overview.mp4",
    "durationMs": 12000
  },
  "climaxSlices": [
    {
      "id": "boss-dual-thunder",
      "title": "二阶段狂暴机械龙 · 雷鸣双刀斩",
      "loadoutTags": ["传说雷鸣双刀", "无限瞬步芯片", "二阶段狂暴机械龙"],
      "clipPath": "clips/boss-dual-thunder.mp4",
      "durationMs": 12000,
      "preloadFiles": [
        "slices/boss-dual-thunder.preset.json",
        "chunks/arena_dragon.json"
      ],
      "presetPath": "slices/boss-dual-thunder.preset.json"
    }
  ]
}
```

## 3. 宿主与游戏双向通信协议（`gamewars-bridge-v1`）

游戏运行在独立不透明源沙箱（Web `<iframe sandbox="allow-scripts">` 或原生自定义 Scheme `gamewars://game/<verId>/`）中，严禁直接读取宿主 Cookie 或 `localStorage`，统一通过 `GameWarsSDK` 通信：

| 方向 | 消息 `type` | 载荷与语义 |
| --- | --- | --- |
| 游戏 → 宿主 | `gamewars:sdk-hello` | SDK 加载完毕，请求宿主下发本次启动上下文 `LaunchContext` |
| 宿主 → 游戏 | `gamewars:init` | `{ mode: "slice" \| "full" \| "continue", sliceId, loadoutTags, preset, initialSave }` |
| 游戏 → 宿主 | `gamewars:ready` | 首帧画面与装备状态已渲染就绪，宿主立即淡出短片封面、交出 100% 触控 |
| 游戏 → 宿主 | `gamewars:save` | `{ reqId, slot, data }` 请求写入永久存档槽（每槽上限 2 MiB，与 LRU 包体缓存隔离） |
| 宿主 → 游戏 | `gamewars:save:ack` | `{ reqId, ok, revision, error }` 返回服务器或本地永久存档槽 CAS 版本号 |
| 游戏 → 宿主 | `gamewars:load` | `{ reqId, slot }` 读取指定存档槽 |
| 宿主 → 游戏 | `gamewars:load:ack` | `{ reqId, ok, slot, revision, data }` |
| 宿主 → 游戏 | `gamewars:lifecycle` | `{ state: "pause" \| "resume" \| "mute" \| "unmute" }` 边缘胶囊呼出或切后台时同步控制 |
