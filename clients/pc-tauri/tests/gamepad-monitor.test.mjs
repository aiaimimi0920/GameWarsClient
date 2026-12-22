import assert from "node:assert/strict";
import test from "node:test";
import { createGamepadMonitor } from "../ui/gamepad-monitor.mjs";

const pad = (id = "Xbox") => ({ connected: true, id, buttons: [] });

function harness(initialPads = []) {
  const win = new EventTarget();
  const doc = new EventTarget();
  doc.hidden = false;
  const frames = new Map();
  const labels = [];
  const inputs = [];
  let pads = initialPads;
  let enabled = true;
  let reads = 0;
  let nextId = 0;
  win.requestAnimationFrame = (callback) => {
    frames.set(++nextId, callback);
    return nextId;
  };
  win.cancelAnimationFrame = (id) => frames.delete(id);
  const monitor = createGamepadMonitor({
    win, doc,
    nav: { getGamepads: () => { reads++; return pads; } },
    isEnabled: () => enabled,
    onConnectionChange: (label) => labels.push(label),
    onGamepad: (p, now) => inputs.push([p, now]),
  });
  return {
    monitor, frames, labels, inputs, win, doc,
    reads: () => reads,
    setPads: (value) => { pads = value; },
    enable: (value) => { enabled = value; monitor.refresh(); },
    event: (name) => win.dispatchEvent(new Event(name)),
    visibility: (hidden) => { doc.hidden = hidden; doc.dispatchEvent(new Event("visibilitychange")); },
    tick: (now = 300) => {
      const callbacks = [...frames.values()];
      frames.clear();
      for (const callback of callbacks) callback(now);
    },
  };
}

test("无手柄时只探测一次，不安排帧循环", () => {
  const h = harness();
  for (let i = 0; i < 120; i++) h.tick();
  assert.equal(h.reads(), 1);
  assert.equal(h.frames.size, 0);
  assert.equal(h.labels.length, 1);
  h.monitor.dispose();
});

test("连接事件唤醒，稳定连接不重复更新 DOM 文案", () => {
  const h = harness();
  const controller = pad();
  h.setPads([null, controller]);
  h.event("gamepadconnected");
  h.event("gamepadconnected");
  assert.equal(h.frames.size, 1);
  for (let i = 0; i < 120; i++) h.tick(i * 16);
  assert.equal(h.inputs.length, 120);
  assert.deepEqual(h.inputs[0], [controller, 0]);
  assert.equal(h.labels.length, 2);
  h.monitor.dispose();
});

test("后台与非首页取消帧循环，返回后只恢复一个循环", () => {
  const h = harness([pad()]);
  h.visibility(true);
  assert.equal(h.frames.size, 0);
  h.enable(false);
  h.visibility(false);
  assert.equal(h.frames.size, 0);
  h.enable(true);
  assert.equal(h.frames.size, 1);
  h.tick();
  assert.equal(h.inputs.length, 1);
  h.monitor.dispose();
});

test("拔除最后一只手柄停止循环，有备用手柄则继续", () => {
  const h = harness([pad()]);
  h.setPads([null, pad("DualSense")]);
  h.event("gamepaddisconnected");
  h.tick();
  assert.equal(h.inputs[0][0].id, "DualSense");
  h.setPads([]);
  h.event("gamepaddisconnected");
  assert.equal(h.frames.size, 0);
  assert.equal(h.labels.at(-1), "手柄：未连接（支持键鼠）");
  h.monitor.dispose();
});

test("漏发拔除事件时下帧也会停止，忽略已断连对象", () => {
  const h = harness([pad()]);
  h.setPads([{ ...pad(), connected: false }]);
  h.tick();
  assert.equal(h.frames.size, 0);
  assert.equal(h.inputs.length, 0);
  h.monitor.dispose();
});

test("销毁后事件不能复活循环", () => {
  const h = harness([pad()]);
  h.monitor.dispose();
  const reads = h.reads();
  h.event("gamepadconnected");
  h.visibility(false);
  h.monitor.refresh();
  assert.equal(h.frames.size, 0);
  assert.equal(h.reads(), reads);
});

test("不支持 Gamepad API 时无后台任务", () => {
  const win = new EventTarget();
  const doc = new EventTarget();
  win.requestAnimationFrame = () => assert.fail("不应请求动画帧");
  const monitor = createGamepadMonitor({
    win, doc, nav: {}, isEnabled: () => true,
    onGamepad: () => assert.fail("不应收到输入"),
    onConnectionChange: (label) => assert.match(label, /未连接/),
  });
  monitor.dispose();
});

test("开玩态低频轮询不占用 rAF，切回信息流态恢复 rAF", () => {
  const win = new EventTarget();
  const doc = new EventTarget();
  doc.hidden = false;
  const frames = new Map();
  const timers = new Map();
  let seq = 0;
  let playing = true;
  const inputs = [];
  win.requestAnimationFrame = (cb) => { frames.set(++seq, cb); return seq; };
  win.cancelAnimationFrame = (id) => frames.delete(id);
  win.setTimeout = (cb) => { timers.set(++seq, cb); return seq; };
  win.clearTimeout = (id) => timers.delete(id);
  const monitor = createGamepadMonitor({
    win, doc, nav: { getGamepads: () => [pad()] },
    isEnabled: () => true,
    isLowFrequency: () => playing,
    onConnectionChange: () => {},
    onGamepad: (p) => inputs.push(p),
  });
  assert.equal(frames.size, 0, "开玩态不应安排逐帧 rAF");
  assert.equal(timers.size, 1, "开玩态应使用低频定时器检查退出组合键");
  const [tid, cb] = [...timers.entries()][0];
  timers.delete(tid);
  cb();
  assert.equal(inputs.length, 1);
  assert.equal(timers.size, 1);
  playing = false;
  monitor.refresh();
  assert.equal(timers.size, 0);
  assert.equal(frames.size, 1);
  monitor.dispose();
  assert.equal(frames.size, 0);
  assert.equal(timers.size, 0);
});
