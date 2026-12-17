// 只缓存实际显示的数据，不保留整份状态快照；相同数据不重建节点和事件监听器。
export function createFeedView({ el, node, fmtBytes, selectClip }) {
  const keys = new Map();
  function replace(id, data, build) {
    const key = JSON.stringify(data);
    if (keys.get(id) === key) return;
    el(id).replaceChildren(...build());
    keys.set(id, key);
  }
  function text(id, value) {
    if (el(id).textContent !== value) el(id).textContent = value;
  }
  function facts(id, pairs) {
    replace(id, pairs, () => pairs.map(([label, value]) => {
      const cell = node("div", "", "fact-cell");
      cell.append(node("span", label), node("strong", value));
      return cell;
    }));
  }
  function renderCache(c) {
    facts("cache-stats-grid", [
      ["当前已用 / 配额", `${fmtBytes(c.usedBytes)} / ${fmtBytes(c.quotaBytes)}`],
      ["已缓存唯一块", `${c.blobCount} 块`],
      ["开玩锁定块 (Pinned)", `${c.pinnedBlobCount} 块`],
      ["独立永久存档槽", `${c.permanentSaveCount} 个`],
    ]);
  }
  function render(feed) {
    const game = feed.currentGame;
    const clip = feed.currentClip;
    if (!game || !clip) {
      text("game-title", "暂无已加载的分片游戏");
      text("game-summary", "");
      text("feed-counter", "0 / 0");
      for (const id of ["clip-pills", "loadout-row", "game-facts"]) replace(id, [], () => []);
      return;
    }
    const orientation = game.orientation || "landscape";
    if (el("stage-viewport").dataset.orientation !== orientation) el("stage-viewport").dataset.orientation = orientation;
    text("feed-counter", `游戏 ${feed.gameIndex + 1}/${feed.totalGames} · 片段 ${feed.clipIndex + 1}/${game.clips.length}`);
    text("game-title", game.title);
    text("game-summary", game.summary || "支持第 1 秒爽点装备直达与账户隔离永久存档。");
    if (!el("save-inspect-game").value) el("save-inspect-game").value = game.gameId;
    const labels = game.clips.map(c => c.kind === "overview" ? "概览短片" : `爽点 · ${c.title}`);
    replace("clip-pills", [game.publicationId, labels], () => labels.map((label, index) => {
      const button = node("button", label, "clip-tab");
      button.type = "button";
      button.addEventListener("click", () => selectClip(index));
      return button;
    }));
    Array.from(el("clip-pills").children).forEach((button, index) => {
      const pressed = String(index === feed.clipIndex);
      if (button.getAttribute("aria-pressed") !== pressed) button.setAttribute("aria-pressed", pressed);
    });
    const tags = clip.kind === "climaxSlice" ? clip.loadoutTags || []
      : game.clips.find(c => c.kind === "climaxSlice")?.loadoutTags || [];
    const kicker = clip.kind === "overview" ? "首推爽点直达" : "进入即得";
    replace("loadout-row", [kicker, tags], () => [node("span", kicker, "loadout-kicker"), ...tags.map(t => node("span", t, "loadout-tag"))]);
    const preload = clip.kind === "climaxSlice" ? clip.preloadBytes : 0;
    facts("game-facts", [
      ["版本标签", game.label],
      ["标准画幅", game.orientation === "portrait" ? "竖屏 9:16" : "横屏 16:9"],
      ["爽点首跳块", preload ? fmtBytes(preload) : "<= 25 MiB"],
      ["整包总体积", fmtBytes(game.totalBytes)],
    ]);
  }
  return { render, renderCache };
}
