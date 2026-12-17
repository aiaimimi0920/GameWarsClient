// 无手柄、隐藏窗口或离开首页时不保留逐帧任务；连接事件负责重新唤醒。
export function createGamepadMonitor({
  onGamepad,
  onConnectionChange,
  isEnabled,
  win = window,
  doc = document,
  nav = navigator,
}) {
  let frame = null;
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

  function cancelFrame() {
    if (frame !== null) win.cancelAnimationFrame(frame);
    frame = null;
  }

  function canPoll() {
    return !disposed && !doc.hidden && isEnabled();
  }

  function tick(now) {
    frame = null;
    if (!canPoll()) return;
    const pad = firstPad();
    updateConnection(pad);
    if (!pad) return;
    onGamepad(pad, now);
    // 回调可能切换 Tab 或销毁监视器，不能在回调之后重新留下后台任务。
    if (canPoll() && frame === null) frame = win.requestAnimationFrame(tick);
  }

  function refresh() {
    cancelFrame();
    if (disposed) return;
    const pad = firstPad();
    updateConnection(pad);
    if (pad && canPoll()) frame = win.requestAnimationFrame(tick);
  }

  function dispose() {
    disposed = true;
    cancelFrame();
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
