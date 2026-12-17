import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";

const root = new URL("../../samples/sky-blade-bastion/", import.meta.url);
const source = readFileSync(new URL("game.js", root), "utf8");

// 运行原始游戏脚本与固定步长循环；只替换 DOM/画布/宿主，不暴露或改写游戏内部状态。
async function battle(sliceId, overrides = {}) {
  const preset = {
    ...JSON.parse(readFileSync(new URL(`slices/${sliceId}.preset.json`, root), "utf8")),
    ...overrides,
  };
  const nodes = new Map(), events = new Map(), frames = new Map(), timers = new Map();
  const toasts = [], errors = [];
  let sequence = 0, now = 0, hpLabel = "", enemyBolts = 0;
  const drawing = new Proxy({}, {
    get(target, key) {
      if (key in target) return target[key];
      if (key === "createLinearGradient") return () => ({ addColorStop() {} });
      if (key === "fillText") return text => { if (text.includes(" · HP ")) hpLabel = text; };
      if (key === "arc") return (_x, _y, radius) => { if (radius === 7) enemyBolts++; };
      return () => {};
    },
  });
  function node(id = "") {
    return {
      textContent: "", style: {}, events: new Map(),
      classList: { add() { if (id === "hud-toast") toasts.push(nodes.get(id).textContent); }, remove() {} },
      addEventListener(name, fn) { this.events.set(name, fn); },
      append() {}, replaceChildren() {}, getContext: () => drawing,
    };
  }
  const context = vm.createContext({
    document: {
      createElement: () => node(),
      getElementById(id) { if (!nodes.has(id)) nodes.set(id, node(id)); return nodes.get(id); },
    },
    addEventListener: (name, fn) => events.set(name, fn),
    performance: { now: () => now },
    requestAnimationFrame: callback => { frames.set(++sequence, callback); return sequence; },
    cancelAnimationFrame: id => frames.delete(id),
    setTimeout: callback => { timers.set(++sequence, callback); return sequence; },
    clearTimeout: id => timers.delete(id),
    fetch: async path => ({ ok: true, json: async () => JSON.parse(readFileSync(new URL(path, root), "utf8")) }),
    GameWarsSDK: {
      getLaunchContext: async () => ({ mode: "slice", preset, sliceId, initialSave: {} }),
      onLifecycle() {}, ready() {}, reportBootError: error => errors.push(error),
      save() { throw new Error("Combat regression must not write saves"); },
      load() { throw new Error("Combat regression must not read saves"); },
    },
  });
  context.window = context;
  await vm.runInContext(source, context);
  assert.deepEqual(errors, []);
  function step(count = 1) {
    for (let i = 0; i < count; i++) {
      now += 1000 / 60;
      const callbacks = [...frames.values()];
      assert.equal(callbacks.length, 1, "只有一个真实帧循环");
      frames.clear();
      enemyBolts = 0;
      callbacks[0](now);
    }
  }
  return {
    step, toasts,
    press: id => nodes.get(id).events.get("pointerdown")(),
    release: id => nodes.get(id).events.get("pointerup")(),
    get hp() { return Number(/ · HP (\d+)\//.exec(hpLabel)?.[1]); },
    get score() { return Number(/战绩 (\d+)/.exec(nodes.get("hud-score").textContent)?.[1]); },
    get scoreLabel() { return nodes.get("hud-score").textContent; },
    get enemyBolts() { return enemyBolts; },
  };
}

function moveToFiringPosition(game) {
  game.press("btn-right");
  game.step(35);
  game.release("btn-right");
  // x≈500，所有 Boss 横向位置均在近战距离之外，确保最后一击来自浮游炮。
}

function fireUntil(game, predicate, limit = 600) {
  for (let frame = 0; frame < limit; frame++) {
    if (frame % 8 === 0) game.press("btn-slash");
    game.step();
    if (predicate()) return;
  }
  assert.fail("在有界帧数内未达到战斗检查点");
}

test("浮游炮非致命命中保留原伤害与计分，不提前推进", async () => {
  const game = await battle("siege-overdrive");
  moveToFiringPosition(game);
  fireUntil(game, () => game.score > 0);
  assert.ok(game.hp > 0 && game.hp < 2200);
  assert.equal(2200 - game.hp, game.score / 35 * 22);
  assert.equal(game.toasts.length, 0);
});

test("浮游炮致命齐射只结算一次，清除旧波子弹且不再刷分", async () => {
  const game = await battle("siege-overdrive", { bossHp: 22 });
  moveToFiringPosition(game);
  fireUntil(game, () => game.score > 0);
  assert.equal(game.hp, 22, "致命命中后立即载入新波次满血目标");
  assert.equal(game.score, 1535, "一次命中 35 分与一次击破奖励 1500 分");
  assert.deepEqual(game.toasts, ["击破阶段！进入第 2 波狂暴轮次"]);
  assert.match(game.scoreLabel, /^第 2 波 · /);
  assert.equal(game.enemyBolts, 0, "清除旧波敌方子弹");
  game.step(10);
  assert.equal(game.enemyBolts, 0, "新波发弹计时从零开始");
  game.step(120);
  assert.equal(game.hp, 22, "未追加攻击时，旧友方子弹不能伤害新波次");
  assert.equal(game.score, 1535);
  assert.equal(game.toasts.length, 1);
});

test("双刀致命命中仍结算一次，并保留原击破奖励", async () => {
  const game = await battle("boss-dual-thunder", { bossHp: 42 });
  game.press("btn-right");
  game.step(52);
  game.release("btn-right");
  game.press("btn-jump");
  fireUntil(game, () => game.score > 0, 40);
  assert.equal(game.hp, 42);
  assert.equal(game.score, 1542);
  assert.deepEqual(game.toasts, ["击破阶段！进入第 3 波狂暴轮次"]);
  assert.match(game.scoreLabel, /^第 3 波 · /);
  assert.equal(game.enemyBolts, 0);
  game.step(120);
  assert.equal(game.score, 1542);
  assert.equal(game.toasts.length, 1);
});

test("实际 2200 HP 浮游炮预设可连续推进两波，停止攻击后不重复结算", async () => {
  const game = await battle("siege-overdrive");
  moveToFiringPosition(game);
  fireUntil(game, () => game.toasts.length === 2, 2400);
  assert.deepEqual(game.toasts, [
    "击破阶段！进入第 2 波狂暴轮次",
    "击破阶段！进入第 3 波狂暴轮次",
  ]);
  assert.equal(game.hp, 2200);
  assert.equal(game.score, 100 * 35 * 2 + 1500 * 2);
  game.step(120);
  assert.equal(game.hp, 2200);
  assert.equal(game.score, 10000);
  assert.equal(game.toasts.length, 2);
});
