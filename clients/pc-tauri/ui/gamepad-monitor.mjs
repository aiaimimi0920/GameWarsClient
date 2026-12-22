// 无手柄、隐藏窗口或离开首页时不保留逐帧任务；开玩态降频轮询退出组合键，避免与游戏 WebGL 竞争主线程 rAF。
export function createGamepadMonitor({
  onGamepad,
  onConnectionChange,
  isEnabled,
  isLowFrequency = () => false,
  lowFrequencyMs = 140,
  win = window,
  doc = document,
  nav = navigator,
}) {
  let frame = null;
  let timer = null;
  let connection = null;
  let disposed = false;

  function firstPad() {
    for (const pad of nav.getGamepads?.() || []) {
      if (pad?.connected) return pad;
    }
    return null;
  }

  function updateConnection(pad) {
    const label = pad ? `手柄：已连接 ${pad.id.slice(0, 22)}` : "手柄：未连接（支持键鼠）";
    if (label !== connection) {
      connection = label;
      onConnectionChange(label);
    }
  }

  function cancelScheduled() {
    if (frame !== null) win.cancelAnimationFrame(frame);
    frame = null;
    if (timer !== null) (win.clearTimeout || clearTimeout)(timer);
    timer = null;
  }

  function canPoll() {
    return !disposed && !doc.hidden && isEnabled();
  }

  function scheduleNext() {
    if (!canPoll() || frame !== null || timer !== null) return;
    if (isLowFrequency()) {
      const setT = win.setTimeout || setTimeout;
      timer = setT(() => {
        timer = null;
        const now = typeof performance !== "undefined" ? performance.now() : Date.now();
        tick(now);
      }, lowFrequencyMs);
    } else {
      frame = win.requestAnimationFrame(tick);
    }
  }

  function tick(now) {
    frame = null;
    timer = null;
    if (!canPoll()) return;
    const pad = firstPad();
    updateConnection(pad);
    if (!pad) return;
    onGamepad(pad, now);
    // 回调可能切换 Tab 或销毁监视器，不能在回调之后重新留下后台任务。
    scheduleNext();
  }

  function refresh() {
    cancelScheduled();
    if (disposed) return;
    const pad = firstPad();
    updateConnection(pad);
    if (pad) scheduleNext();
  }

  function dispose() {
    disposed = true;
    cancelScheduled();
    win.removeEventListener("gamepadconnected", refresh);
    win.removeEventListener("gamepaddisconnected", refresh);
    doc.removeEventListener("visibilitychange", refresh);
  }

  win.addEventListener("gamepadconnected", refresh);
  win.addEventListener("gamepaddisconnected", refresh);
  doc.addEventListener("visibilitychange", refresh);
  refresh();
  return { refresh, dispose };
}
