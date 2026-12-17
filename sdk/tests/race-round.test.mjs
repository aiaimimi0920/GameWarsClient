import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";

const root = new URL("../../samples/neon-drift-circuit/", import.meta.url);
const source = readFileSync(new URL("game.js", root), "utf8");

async function race({ preset = {}, bestScore = 0, flat = false } = {}) {
  const config = { ...JSON.parse(readFileSync(new URL("slices/final-hairpin-nitro.preset.json", root), "utf8")), ...preset };
  const nodes = new Map(), frames = new Map(), timers = new Map(), errors = [], writes = [], toasts = [];
  let sequence = 0, now = 0, lifecycle;
  const drawing = new Proxy({}, { get: (target, key) => target[key] ?? (() => {}) });
  function node(id = "") {
    return { textContent: "", hidden: true, disabled: false, events: new Map(),
      classList: { add() { if (id === "race-toast") toasts.push(nodes.get(id).textContent); }, remove() {} },
      addEventListener(name, callback) { this.events.set(name, callback); },
      append() {}, replaceChildren() {}, getContext: () => drawing };
  }
  const math = Object.create(Math);
  math.random = () => 0.5;
  const context = vm.createContext({
    Math: math,
    document: { createElement: node, getElementById(id) {
      if (!nodes.has(id)) nodes.set(id, node(id));
      return nodes.get(id);
    } },
    addEventListener() {},
    performance: { now: () => now },
    requestAnimationFrame: callback => { frames.set(++sequence, callback); return sequence; },
    cancelAnimationFrame: id => frames.delete(id),
    setTimeout: callback => { timers.set(++sequence, callback); return sequence; },
    clearTimeout: id => timers.delete(id),
    fetch: async path => ({ ok: true, json: async () => {
      const data = JSON.parse(readFileSync(new URL(path, root), "utf8"));
      return flat ? { ...data, curves: [0] } : data;
    } }),
    GameWarsSDK: {
      getLaunchContext: async () => ({ mode: "slice", preset: config, initialSave: { bestScore } }),
      onLifecycle: callback => { lifecycle = callback; },
      ready() {}, reportBootError: error => errors.push(error),
      load: async () => ({ data: { bestScore }, revision: 1 }),
      save: async (slot, data) => { writes.push({ slot, data }); return { revision: 2 }; },
    },
  });
  context.window = context;
  await vm.runInContext(source, context);
  assert.deepEqual(errors, []);
  const game = {
    step(count = 1) {
      for (let i = 0; i < count; i++) {
        now += 1000 / 60;
        assert.ok(frames.size <= 1, "不得重复启动帧循环");
        const callbacks = [...frames.values()]; frames.clear();
        callbacks.forEach(callback => callback(now));
      }
    },
    press: id => nodes.get(id).events.get("pointerdown")(),
    release: id => nodes.get(id).events.get("pointerup")(),
    click: id => nodes.get(id).events.get("click")(),
    text: id => nodes.get(id)?.textContent ?? "",
    get score() { return Number(/(?:本局|漂移分)\s*(\d+)/.exec(game.text("race-score"))?.[1]); },
    get charges() { return (game.text("race-nitro").match(/●/g) ?? []).length; },
    get frames() { return frames.size; },
    get resultVisible() { return nodes.get("race-result")?.hidden === false; },
    lifecycle: state => lifecycle({ state }),
    writes, toasts,
  };
  game.step();
  return game;
}

test("未操作不再通过开局氮气和车辆回收自动得分", async () => {
  const game = await race();
  game.step(600);
  assert.equal(game.score, 0);
});

test("氮气耗尽后再次点击不能凭空补满", async () => {
  const game = await race({ preset: { baseSpeedKmh: 10, boostSpeedKmh: 20 }, flat: true });
  game.step(120);
  for (let i = 0; i < 3; i++) {
    game.press("boost-nitro");
    game.step(180);
  }
  assert.equal(game.charges, 0);
  game.press("boost-nitro");
  game.step();
  assert.equal(game.charges, 0);
  assert.equal(game.text("race-speed"), "10 km/h");
});

test("历史最佳纪录不作为新一局起始分，读档不替换正在进行的分数", async () => {
  const game = await race({ bestScore: 27864 });
  assert.equal(game.score, 0);
  await game.click("race-load");
  game.step();
  assert.equal(game.score, 0);
  assert.match(game.text("race-best"), /27864/);
  assert.equal(game.writes.length, 0);
  await game.click("race-save");
  assert.equal(game.writes[0].slot, "best-run");
  assert.equal(game.writes[0].data.bestScore, 27864, "手动保存较低本局分也不能覆盖高纪录");
});

test("只有赛道内的有效漂移集气，逐管恢复且不超过三管", async () => {
  const game = await race({ preset: { baseSpeedKmh: 10, boostSpeedKmh: 20, nitroCharges: 0 }, flat: true });
  game.step(180);
  assert.equal(game.charges, 0);
  for (let i = 0; i < 48; i++) {
    game.press("steer-right"); game.step(8); game.release("steer-right");
    game.press("steer-left"); game.step(8); game.release("steer-left");
  }
  assert.equal(game.charges, 3);
  assert.ok(game.score > 0);
  assert.match(game.text("race-condition"), /车况 3\/3 · 集气 0%/);
});

test("护栏碰撞消耗车况，结算后冻结输入、积分和帧循环，重开恢复装备", async () => {
  const game = await race();
  game.press("steer-right");
  game.step(600);
  assert.equal(game.text("race-result-title"), "车辆损毁");
  assert.ok(game.resultVisible);
  assert.equal(game.frames, 0);
  const points = game.score;
  game.press("boost-nitro"); game.press("steer-left"); game.step(600);
  assert.equal(game.score, points);
  assert.equal(game.writes.length, 0, "结算和重开都不自动保存");
  await game.click("race-retry");
  game.step();
  assert.equal(game.resultVisible, false);
  assert.equal(game.score, 0);
  assert.equal(game.charges, 3);
  assert.match(game.text("race-condition"), /车况 3\/3/);
  assert.equal(game.frames, 1);
});

test("车辆相遇发生碰撞，并有短暂保护避免同帧反复扣车况", async () => {
  const game = await race({ flat: true });
  game.press("steer-left"); game.step(17); game.release("steer-left");
  game.step(75);
  assert.ok(game.toasts.some(message => message.startsWith("碰撞车辆")));
  assert.match(game.text("race-condition"), /车况 2\/3/);
});

test("安全驾驶到达终点会结算且停止循环，保持历史最佳并可重开", async () => {
  const game = await race({ preset: { baseSpeedKmh: 360, boostSpeedKmh: 360 }, bestScore: 27864, flat: true });
  game.press("steer-right"); game.step(22); game.release("steer-right");
  game.step(1400);
  assert.equal(game.text("race-result-title"), "冲线成功");
  assert.match(game.text("race-result-summary"), /行驶 1800m/);
  assert.equal(game.frames, 0);
  assert.match(game.text("race-best"), /27864/);
  assert.equal(game.writes.length, 0);
  game.lifecycle("pause"); game.lifecycle("resume");
  assert.equal(game.frames, 0, "已结算页面恢复前台不重启游戏循环");
  await game.click("race-retry"); await game.click("race-retry");
  assert.equal(game.frames, 1);
  game.step();
  assert.equal(game.score, 0);
});

test("暂停不耗挑战时间，恢复不补跑后台时间，超时正确结算", async () => {
  const game = await race({ preset: { baseSpeedKmh: 10, boostSpeedKmh: 20 }, flat: true });
  game.step(60);
  const progress = game.text("race-progress");
  game.lifecycle("pause"); game.step(1800);
  assert.equal(game.text("race-progress"), progress);
  assert.equal(game.frames, 0);
  game.lifecycle("resume"); game.step();
  assert.equal(game.resultVisible, false);
  game.step(1800);
  assert.equal(game.text("race-result-title"), "挑战超时");
  assert.equal(game.frames, 0);
  assert.equal(game.score, 0);
});
