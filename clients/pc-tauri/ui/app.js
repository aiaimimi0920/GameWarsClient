import { createDesktopPlayBridge } from "./play-bridge.js";
import { createGamepadMonitor } from "./gamepad-monitor.mjs";
import { createFeedView } from "./feed-view.mjs";
import { createFeedMedia } from "./feed-media.mjs";

const isWindowsWebView2 = navigator.userAgent.includes("Windows");

function vfsUrl(pubId, relPath) {
  const clean = String(relPath || "").replace(/^\/+/, "");
  return isWindowsWebView2
    ? `http://gamewars-game.localhost/${encodeURIComponent(pubId)}/${clean}`
    : `gamewars-game://localhost/${encodeURIComponent(pubId)}/${clean}`;
}

function resolveClipUrl(pubId, clip) {
  if (clip.clipUrl?.startsWith("http://") || clip.clipUrl?.startsWith("https://")) {
    return clip.clipUrl;
  }
  return vfsUrl(pubId, clip.clipPath);
}

async function invoke(cmd, args = {}) {
  const tauriInvoke = window.__TAURI__?.core?.invoke;
  if (!tauriInvoke) {
    throw new Error("当前未运行在 Tauri 2 桌面宿主环境");
  }
  return tauriInvoke(cmd, args);
}

function el(id) {
  return document.getElementById(id);
}

function node(tag, text = "", className = "") {
  const n = document.createElement(tag);
  if (text) n.textContent = text;
  if (className) n.className = className;
  return n;
}

function fmtBytes(bytes) {
  if (!bytes || bytes < 1024) return `${bytes || 0} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

let statusSnap = null;
let currentTab = "feed";
let capsuleFolded = false;
let activeSocialPubId = "";
let socialState = {
  likeCount: 0,
  bookmarkCount: 0,
  followerCount: 0,
  liked: false,
  bookmarked: false,
  following: false,
};

function setBanner(msg) {
  el("status-banner").textContent = msg;
}

function releaseStageVideoDecoder() {
  feedMedia.release();
}

const feedMedia = createFeedMedia({
  video: el("stage-video"),
  prewarm: () => invoke("gamewars_prewarm_step"),
  onError: (error) => console.warn("GameWars prewarm failed", error),
});
const feedView = createFeedView({
  el, node, fmtBytes,
  selectClip: async (index) => paintFeed(await invoke("gamewars_select_clip", { index })),
});

const playBridge = createDesktopPlayBridge({
  el,
  invoke,
  vfsUrl,
  paintStatus,
  setBanner,
  releaseStageVideoDecoder,
  isStageVisible: () => currentTab === "feed" && !document.hidden,
});

function switchTab(name) {
  currentTab = name;
  gamepadMonitor.refresh();
  const titles = {
    feed: ["原生 Rust VFS · 零 GC 流式直通", "刷一下，换个游戏"],
    arcade: ["缓存与账户存档物理分仓", "我的游廊与 20 GiB 本地缓存仓"],
    creator: ["PC 旗舰端专属能力", "创作者 1 GiB 分片打包与差量提审台"],
    cloud: ["跨五端 NAccount 互通", "GameWarsServer 云端网关与身份连接"],
  };
  for (const key of ["feed", "arcade", "creator", "cloud"]) {
    el(`tab-${key}`).setAttribute("aria-pressed", String(key === name));
    el(`panel-${key}`).hidden = key !== name;
  }
  el("view-kicker").textContent = titles[name][0];
  el("view-heading").textContent = titles[name][1];

  if (name === "arcade") {
    void invoke("gamewars_get_status").then(paintStatus).catch(() => {});
  }
  if (name !== "feed") {
    releaseStageVideoDecoder();
    playBridge.postLifecycle("pause");
  } else if (playBridge.hasActiveSession()) {
    playBridge.postLifecycle("resume");
  } else if (statusSnap?.feed) {
    paintFeed(statusSnap.feed);
  }
}

for (const key of ["feed", "arcade", "creator", "cloud"]) {
  el(`tab-${key}`).addEventListener("click", () => switchTab(key));
}

document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    releaseStageVideoDecoder();
    playBridge.postLifecycle("pause");
  } else if (currentTab === "feed") {
    if (playBridge.hasActiveSession()) {
      playBridge.postLifecycle("resume");
    } else if (statusSnap?.feed) {
      paintFeed(statusSnap.feed);
    }
  }
});

function paintStatus(snap) {
  statusSnap = snap;
  el("api-origin-input").value = snap.apiOrigin;
  el("io-breaker-pill").textContent = snap.playModeIoLocked
    ? "I/O 调度：开玩独占（后台预取已熔断）"
    : "I/O 调度：信息流预热态";
  el("auth-pill").textContent = snap.authenticatedPrincipal
    ? `身份：${snap.authenticatedPrincipal}（分仓 ${snap.saveNamespace.slice(0, 12)}）`
    : "身份：本地访客隔离存档仓";

  feedView.renderCache(snap.cache);
  paintFeed(snap.feed);
}

function paintFeed(feed) {
  if (statusSnap) statusSnap.feed = feed;
  feedView.render(feed);
  const game = feed.currentGame;
  const clip = feed.currentClip;

  if (!game || !clip) {
    playBridge.unmountActivePlaySession();
    releaseStageVideoDecoder();
    return;
  }

  const prevPlaying = Boolean(statusSnap?.playModeIoLocked);
  const isPlaying = feed.stage.type === "playing";
  if (statusSnap) {
    statusSnap.playModeIoLocked = isPlaying;
    el("io-breaker-pill").textContent = isPlaying
      ? "I/O 调度：开玩独占（后台预取已熔断）"
      : "I/O 调度：信息流预热态";
  }
  if (prevPlaying !== isPlaying && typeof gamepadMonitor !== "undefined") {
    gamepadMonitor.refresh();
  }
  void syncDesktopSocial(game.publicationId);
  if (!isPlaying) {
    playBridge.unmountActivePlaySession();
    if (currentTab === "feed" && !document.hidden) {
      feedMedia.show(resolveClipUrl(game.publicationId, clip), `${game.publicationId}:${feed.clipIndex}`);
    }
  } else {
    feedMedia.pause();
  }
}

function paintDesktopSocial(creatorName) {
  const box = el("desktop-social-box");
  if (!box) return;
  if (creatorName) el("desktop-creator-line").textContent = `创作者：${creatorName}`;
  el("btn-social-like").textContent = `♥ 喜欢 ${socialState.likeCount}`;
  el("btn-social-bookmark").textContent = `★ 收藏 ${socialState.bookmarkCount}`;
  el("btn-social-follow").textContent = socialState.following
    ? `✓ 已关注 · ${socialState.followerCount}`
    : `+ 关注 · ${socialState.followerCount}`;
}

async function syncDesktopSocial(pubId) {
  const box = el("desktop-social-box");
  if (!box) return;
  if (!pubId || pubId.startsWith("local-")) {
    activeSocialPubId = "";
    box.hidden = true;
    return;
  }
  if (activeSocialPubId === pubId && !box.hidden) return;
  activeSocialPubId = pubId;
  try {
    const data = await invoke("gamewars_request_social", {
      authGeneration: statusSnap?.authGeneration || 1,
      command: { op: "status", publication: pubId },
    });
    if (activeSocialPubId !== pubId) return;
    socialState = {
      likeCount: data.likeCount || 0,
      bookmarkCount: data.bookmarkCount || 0,
      followerCount: data.followerCount || 0,
      liked: Boolean(data.liked),
      bookmarked: Boolean(data.bookmarked),
      following: Boolean(data.following),
    };
    box.hidden = false;
    paintDesktopSocial(data.creator?.displayName || "GameWars 创作者");
  } catch {
    box.hidden = true;
  }
}

async function toggleDesktopSocial(kind, currentFlag) {
  if (!activeSocialPubId) return;
  if (!statusSnap?.authenticatedPrincipal) {
    setBanner("请先在「云同步与 NAccount」标签页登录后再进行喜欢、收藏或关注。");
    return;
  }
  try {
    const updated = await invoke("gamewars_request_social", {
      authGeneration: statusSnap.authGeneration,
      command: { op: "set", publication: activeSocialPubId, kind, enabled: !currentFlag },
    });
    socialState = { ...socialState, ...updated };
    paintDesktopSocial(updated.creator?.displayName);
  } catch (err) {
    setBanner(`社交互动未完成：${err}`);
  }
}

el("btn-social-like")?.addEventListener("click", () => void toggleDesktopSocial("like", socialState.liked));
el("btn-social-bookmark")?.addEventListener("click", () =>
  void toggleDesktopSocial("bookmark", socialState.bookmarked),
);
el("btn-social-follow")?.addEventListener("click", () =>
  void toggleDesktopSocial("follow", socialState.following),
);

el("btn-play-slice").addEventListener("click", () => void playBridge.startPlay(false));
el("btn-play-full").addEventListener("click", () => void playBridge.startPlay(true));
el("cap-full").addEventListener("click", () => void playBridge.startPlay(true));
el("cap-exit").addEventListener("click", () => void playBridge.exitPlayToFeed());
el("cap-next").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    playBridge.unmountActivePlaySession();
    paintFeed(await invoke("gamewars_swipe_game", { delta: 1 }));
  }),
);
el("cap-fold").addEventListener("click", () => {
  capsuleFolded = !capsuleFolded;
  el("cap-next").hidden = capsuleFolded;
  el("cap-full").hidden = capsuleFolded;
});

el("btn-prev-game").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    playBridge.unmountActivePlaySession();
    paintFeed(await invoke("gamewars_swipe_game", { delta: -1 }));
  }),
);
el("btn-next-game").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    playBridge.unmountActivePlaySession();
    paintFeed(await invoke("gamewars_swipe_game", { delta: 1 }));
  }),
);
el("btn-prev-clip").addEventListener("click", async () => {
  paintFeed(await invoke("gamewars_swipe_clip", { delta: -1 }));
});
el("btn-next-clip").addEventListener("click", async () => {
  paintFeed(await invoke("gamewars_swipe_clip", { delta: 1 }));
});

el("btn-fullscreen").addEventListener("click", () => void invoke("gamewars_toggle_fullscreen"));

async function syncCloudFeed() {
  return playBridge.enqueuePlayTransition(async () => {
    try {
      setBanner("正在从 GameWarsServer 拉取 #games 信息流…");
      playBridge.unmountActivePlaySession();
      await invoke("gamewars_sync_remote_feed", { orientation: null });
      paintStatus(await invoke("gamewars_get_status"));
      setBanner("已同步远端分片游戏流！");
    } catch (err) {
      setBanner(`云端同步未成功（保留本地游廊）：${err}`);
    }
  });
}
el("btn-sync-cloud").addEventListener("click", () => void syncCloudFeed());
el("btn-pull-feed-now").addEventListener("click", () => void syncCloudFeed());

el("btn-apply-quota").addEventListener("click", async () => {
  const gb = Number(el("quota-select").value);
  paintStatus(await invoke("gamewars_set_cache_quota_gb", { quotaGb: gb }));
  setBanner(`本地 LRU 缓存配额已调整为 ${gb} GiB。`);
});
el("btn-clear-cache").addEventListener("click", async () => {
  const [removed, snap] = await invoke("gamewars_clear_blob_cache");
  paintStatus(snap);
  setBanner(`已回收 ${removed} 个未锁定游戏块；全部账户永久存档 100% 保留。`);
});
el("btn-inspect-saves").addEventListener("click", async () => {
  const gid = el("save-inspect-game").value.trim();
  if (!gid) return;
  try {
    const list = await invoke("gamewars_list_saves", { gameId: gid });
    el("saves-list").textContent = list.length
      ? JSON.stringify(list, null, 2)
      : `当前账户命名空间下游戏 ${gid} 暂无本地存档槽记录。`;
  } catch (err) {
    el("saves-list").textContent = `查询失败：${err}`;
  }
});

el("btn-verify-pack").addEventListener("click", async () => {
  try {
    const report = await invoke("gamewars_verify_or_pack_dir", {
      sourceDir: el("creator-src-dir").value.trim(),
      outDir: el("creator-out-dir").value.trim() || null,
    });
    el("creator-report").textContent = JSON.stringify(report, null, 2);
    setBanner(`分片包《${report.title}》校验通过！`);
  } catch (err) {
    el("creator-report").textContent = `校验失败：\n${err}`;
  }
});
el("btn-import-sample").addEventListener("click", async () => {
  try {
    const snap = await invoke("gamewars_import_local_sample", {
      sampleDir: el("creator-src-dir").value.trim(),
    });
    paintStatus(snap);
    switchTab("feed");
    setBanner("已将该游戏目录打包导入本地 20GB 块仓并挂载进信息流！");
  } catch (err) {
    el("creator-report").textContent = `导入失败：\n${err}`;
  }
});
el("btn-upload-version").addEventListener("click", async () => {
  try {
    const explicitGameId = el("upload-game-id").value.trim();
    const label = el("upload-ver-label").value.trim();
    const sourceDir = el("creator-src-dir").value.trim();
    const receipt = explicitGameId
      ? await invoke("gamewars_upload_creator_version", {
          gameId: explicitGameId,
          gameRevision: Number(el("upload-game-rev").value || 1),
          label,
          sourceDir,
        })
      : await invoke("gamewars_auto_upload_dir", { label, sourceDir });
    el("upload-receipt").textContent = JSON.stringify(receipt, null, 2);
    setBanner(`版本 ${receipt.label} 已差量上传并进入爽点并排审核队列！`);
  } catch (err) {
    el("upload-receipt").textContent = `上传失败：\n${err}`;
  }
});

el("btn-save-origin").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    try {
      const snap = await invoke("gamewars_set_api_origin", {
        origin: el("api-origin-input").value.trim(),
      });
      if (snap.feed?.stage?.type !== "playing") {
        playBridge.unmountActivePlaySession();
      }
      paintStatus(snap);
      setBanner(`已切换网关地址至 ${snap.apiOrigin}（旧登录凭据已按安全域自动隔离清除）`);
    } catch (err) {
      setBanner(`网关地址校验未通过：${err}`);
    }
  }),
);
el("btn-browser-login")?.addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    try {
      const clientId =
        el("oauth-client-id-input")?.value.trim() ||
        "2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB";
      setBanner("已打开系统浏览器等待 NAccount 授权回调（127.0.0.1:43821）…");
      const snap = await invoke("gamewars_browser_login", { clientId });
      playBridge.unmountActivePlaySession();
      paintStatus(snap);
      setBanner(`NAccount 浏览器自动登录成功：${snap.authenticatedPrincipal}`);
    } catch (err) {
      setBanner(`浏览器登录未完成：${err}`);
    }
  }),
);
el("btn-pkce-generate").addEventListener("click", async () => {
  try {
    const clientId =
      el("oauth-client-id-input")?.value.trim() ||
      "2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB";
    const pkce = await invoke("gamewars_start_pkce", {
      clientId,
      redirectUri: "http://127.0.0.1:43821/oauth/callback",
    });
    el("pkce-output").hidden = false;
    el("pkce-output").textContent = JSON.stringify(pkce, null, 2);
  } catch (err) {
    setBanner(`生成 PKCE 挑战失败：${err}`);
  }
});
el("btn-complete-oauth")?.addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    try {
      const cbUrl = el("oauth-callback-input").value.trim();
      const snap = await invoke("gamewars_complete_oauth", { callbackUrl: cbUrl });
      playBridge.unmountActivePlaySession();
      el("oauth-callback-input").value = "";
      paintStatus(snap);
      setBanner(`OAuth2 授权码核验兑换成功：${snap.authenticatedPrincipal}`);
    } catch (err) {
      setBanner(`OAuth2 回调核验失败：${err}`);
    }
  }),
);
el("btn-connect-token").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    try {
      const snap = await invoke("gamewars_set_bearer_token", {
        token: el("bearer-input").value.trim(),
        verifyRemote: true,
      });
      playBridge.unmountActivePlaySession();
      el("bearer-input").value = "";
      paintStatus(snap);
      setBanner(`身份已核验连接：${snap.authenticatedPrincipal}`);
    } catch (err) {
      setBanner(`令牌核验失败：${err}`);
    }
  }),
);
el("btn-clear-token").addEventListener("click", () =>
  playBridge.enqueuePlayTransition(async () => {
    const snap = await invoke("gamewars_set_bearer_token", { token: "", verifyRemote: false });
    playBridge.unmountActivePlaySession();
    paintStatus(snap);
    setBanner("已清除登录会话，切换至独立本地访客存档命名空间。");
  }),
);

window.addEventListener("keydown", (e) => {
  if (e.key === "F11") {
    e.preventDefault();
    void invoke("gamewars_toggle_fullscreen");
    return;
  }
  if (currentTab !== "feed" || e.target?.matches?.("input,textarea,select")) return;
  const isPlaying = statusSnap?.feed?.stage?.type === "playing";
  if (isPlaying) {
    if (e.key === "Escape") el("cap-exit").click();
    return;
  }
  if (e.key === "ArrowDown") el("btn-next-game").click();
  else if (e.key === "ArrowUp") el("btn-prev-game").click();
  else if (e.key === "ArrowLeft") el("btn-prev-clip").click();
  else if (e.key === "ArrowRight") el("btn-next-clip").click();
  else if (e.key === "Enter") el("btn-play-slice").click();
});

let lastPadTick = 0;
function handleGamepad(p, now) {
  if (now - lastPadTick > 280) {
    const isPlaying = statusSnap?.feed?.stage?.type === "playing";
    if (isPlaying) {
      if (p.buttons[8]?.pressed && p.buttons[9]?.pressed) {
        lastPadTick = now;
        el("cap-exit").click();
      }
    } else if (currentTab === "feed") {
      if (p.buttons[13]?.pressed) {
        lastPadTick = now;
        el("btn-next-game").click();
      } else if (p.buttons[12]?.pressed) {
        lastPadTick = now;
        el("btn-prev-game").click();
      } else if (p.buttons[14]?.pressed || p.buttons[4]?.pressed) {
        lastPadTick = now;
        el("btn-prev-clip").click();
      } else if (p.buttons[15]?.pressed || p.buttons[5]?.pressed) {
        lastPadTick = now;
        el("btn-next-clip").click();
      } else if (p.buttons[0]?.pressed) {
        lastPadTick = now;
        el("btn-play-slice").click();
      }
    }
  }
}
const gamepadMonitor = createGamepadMonitor({
  onGamepad: handleGamepad,
  onConnectionChange: (label) => { el("gamepad-pill").textContent = label; },
  isEnabled: () => currentTab === "feed",
  isLowFrequency: () => statusSnap?.feed?.stage?.type === "playing",
});

(async () => {
  try {
    const snap = await invoke("gamewars_get_status");
    paintStatus(snap);
    const startupWarn = await invoke("gamewars_take_startup_notice");
    if (startupWarn) {
      setBanner(startupWarn);
    } else {
      setBanner(`gamewars-core 已就绪（已载入 ${snap.feed.totalGames} 款本地/缓存分片游戏）`);
    }
  } catch (err) {
    setBanner(`前端预览模式：${err.message}`);
  }
})();
