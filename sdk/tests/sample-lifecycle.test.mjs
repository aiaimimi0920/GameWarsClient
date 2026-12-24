import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";

const sdkSource = readFileSync(new URL("../gamewars-sdk.js", import.meta.url), "utf8");
const samples = new URL("../../samples/", import.meta.url);
for (const slug of ["sky-blade-bastion", "neon-drift-circuit"]) {
  const root = new URL(`${slug}/`, samples);
  const manifest = JSON.parse(readFileSync(new URL("gamewars.game.json", root), "utf8"));
  for (const slice of manifest.climaxSlices) {
    async function runSample(saveContext, expectedSlot) {
      const frames = new Map(), timers = new Map(), messages = [], nodes = new Map();
      let sequence = 0, draws = 0;
      const drawing = new Proxy({}, {
        get: (_target, key) => key === "createLinearGradient"
          ? () => ({ addColorStop() {} })
          : () => { if (key === "fillRect") draws++; },
        set: () => true,
      });
      function node() {
        return { textContent: "", style: {}, classList: { add() {}, remove() {} },
          addEventListener() {}, append() {}, replaceChildren() {}, getContext: () => drawing };
      }
      const context = vm.createContext({
        URLSearchParams,
        location: { hash: "#gamewarsBoot=boot", search: "?gamewarsHosted=1", pathname: "/index.html" },
        __GAMEWARS_NATIVE__: { invoke: raw => messages.push(JSON.parse(raw)) },
        addEventListener() {},
        document: { createElement: node, getElementById: id => {
          if (!nodes.has(id)) nodes.set(id, node());
          return nodes.get(id);
        } },
        performance: { now: () => 0 },
        requestAnimationFrame: callback => { frames.set(++sequence, callback); return sequence; },
        cancelAnimationFrame: id => frames.delete(id),
        setTimeout: callback => { timers.set(++sequence, callback); return sequence; },
        clearTimeout: id => timers.delete(id),
        fetch: async path => ({ ok: true, json: async () => JSON.parse(readFileSync(new URL(path, root), "utf8")) }),
      });
      context.window = context;
      vm.runInContext(sdkSource, context);
      function deliver(type, extra = {}) {
        context.__gamewarsDeliverNativeMessage({ protocol: "gamewars-bridge-v1", sessionId: "sid", docToken: "doc", type, ...extra });
      }
      const launch = context.GameWarsSDK.getLaunchContext();
      const preset = JSON.parse(readFileSync(new URL(slice.presetPath, root), "utf8"));
      deliver("gamewars:init", { context: { sessionId: "sid", mode: "slice", sliceId: slice.id, preset, ...saveContext } });
      await launch;
      deliver("gamewars:lifecycle", { state: "pause" });
      await vm.runInContext(readFileSync(new URL("game.js", root), "utf8"), context);
      assert.deepEqual(messages.filter(m => m.type === "gamewars:boot-error"), []);
      assert.ok(draws > 0, "暂停初始化仍绘制首帧");
      assert.equal(messages.filter(m => m.type === "gamewars:ready").length, 1);
      assert.equal(frames.size, 0);
      const loads = messages.filter(m => m.type === "gamewars:load");
      assert.deepEqual(loads.map(m => m.slot), expectedSlot ? [expectedSlot] : []);
      if (expectedSlot) deliver("gamewars:load:ack", { reqId: loads[0].reqId, ok: true, data: null });
      assert.equal(timers.size, 0);
      deliver("gamewars:lifecycle", { state: "resume" });
      deliver("gamewars:lifecycle", { state: "resume" });
      assert.equal(frames.size, 1);
      const callbacks = [...frames.values()]; frames.clear();
      callbacks.forEach(callback => callback(17));
      assert.equal(frames.size, 1);
      assert.equal(messages.filter(m => m.type === "gamewars:ready").length, 1);
      deliver("gamewars:lifecycle", { state: "pause" });
      assert.equal(frames.size, 0);
    }
    test(`R10 ${slug}/${slice.id} 初始化暂停不留帧循环，恢复后只有一个循环`, async () => {
      await runSample({ initialSave: {} });
    });
    if (slice === manifest.climaxSlices[0]) {
      test(`${slug} 仅成功读过同一云存档槽时免去空档回读`, async () => {
        const slot = slug === "sky-blade-bastion" ? "progress" : "best-run";
        await runSample({ initialSave: null }, slot);
        await runSample({ initialSave: null, initialSaveSlot: "other" }, slot);
        await runSample({ initialSave: null, initialSaveSlot: "progress" }, slot === "progress" ? null : slot);
      });
    }
  }
  test(`${slug} 使用与主 SDK 完全一致的副本`, () => {
    assert.equal(readFileSync(new URL("gamewars-sdk.js", root), "utf8"), sdkSource);
  });
}
