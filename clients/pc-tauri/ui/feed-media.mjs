export function createFeedMedia({ video, prewarm, onError }) {
  let playing = false;
  let generation = 0;
  let pending = null;
  let inFlight = false;
  let prewarmKey = null;

  async function drain() {
    if (inFlight) return;
    inFlight = true;
    try {
      while (pending !== null) {
        pending = null;
        try { await prewarm(); } catch (error) { onError(error); }
      }
    } finally { inFlight = false; }
  }

  function show(url, key = url) {
    const changed = video.getAttribute("src") !== url;
    if (changed) {
      video.setAttribute("src", url);
      playing = false;
    }
    if (!playing) {
      playing = true;
      const attempt = ++generation;
      Promise.resolve(video.play()).catch(() => {
        if (generation === attempt) playing = false;
      });
    }
    // 同一短片的状态重绘不重复 IPC；忙碌时仅保留一次最新预热意图。
    if (prewarmKey !== key) { prewarmKey = key; pending = key; void drain(); }
  }

  function pause() {
    generation++;
    if (playing) video.pause();
    playing = false;
    pending = null;
    prewarmKey = null;
  }

  function release() {
    pause();
    if (video.hasAttribute("src")) {
      video.removeAttribute("src");
      video.load();
    }
  }
  return { show, pause, release };
}
