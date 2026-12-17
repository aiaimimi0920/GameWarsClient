import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";
import { elements, element, deferred, settle } from "./ui-fixture.mjs";

const source = readFileSync(new URL("../ui/play-bridge.js", import.meta.url), "utf8").replace("export function", "function");
function harness({ ready = async () => {}, fetcher = async () => ({ ok: true, json: async () => ({}) }), savedProgress = null, visible = true } = {}) {
  const { el } = elements();
  const events = new Map(), timers = new Map(), calls = [], messages = [];
  let seq = 0, releases = 0;
  el("stage-video").pause = () => {};
  const context = vm.createContext({
    window: { addEventListener: (key, fn) => events.set(key, fn) },
    document: { createElement: () => ({ ...element(), contentWindow: {} }) },
    crypto: { randomUUID: () => "doc-token" }, AbortController, fetch: fetcher,
    setTimeout: fn => { timers.set(++seq, fn); return seq; }, clearTimeout: id => timers.delete(id),
  });
  vm.runInContext(source, context);
  const bridge = context.createDesktopPlayBridge({
    el, vfsUrl: (pub, path) => `https://${pub}/${path}`, paintStatus() {}, setBanner() {},
    releaseStageVideoDecoder: () => releases++, isStageVisible: () => visible,
    invoke: async (name) => {
      calls.push(name);
      if (name === "gamewars_mark_ready") return ready();
      if (name === "gamewars_load_session_slot") return savedProgress;
      if (name === "gamewars_enter_play") return { feed: { currentGame: { title: "game" }, activeTicket: { sessionId: "sid", bootToken: "boot", mode: "slice", presetPath: "preset.json" } } };
    },
  });
  const port = { postMessage: m => messages.push(m), start() {}, close() { this.closed = true; } };
  return { bridge, calls, messages, timers, releases: () => releases,
    hello: () => events.get("message")({ source: el("iframe-host").children[0].contentWindow, data: { protocol: "gamewars-bridge-v1", type: "gamewars:sdk-hello", bootToken: "boot" }, ports: [port] }),
    ready: () => port.onmessage({ data: { protocol: "gamewars-bridge-v1", type: "gamewars:ready", sessionId: "sid", docToken: "doc-token" } }),
  };
}

test("R4 重复 ready 仅调用一次原生接口，失败后仍可重试", async () => {
  const task = deferred(); let attempts = 0;
  const h = harness({ ready: () => { attempts++; return attempts === 1 ? task.promise : Promise.resolve(); } });
  await h.bridge.startPlay(false); await h.hello();
  for (let i = 0; i < 100; i++) h.ready();
  assert.equal(attempts, 1);
  task.reject(new Error("temporary")); await settle();
  h.ready(); await settle(); h.ready();
  assert.equal(attempts, 2);
  assert.equal(h.releases(), 1);
  h.bridge.unmountActivePlaySession();
  assert.equal(h.timers.size, 0);
});

test("R5 初始化前的 pause 在 init 后投递，重复通知不重复跨端消息", async () => {
  const task = deferred();
  const h = harness({ fetcher: () => task.promise });
  await h.bridge.startPlay(false);
  const hello = h.hello();
  h.bridge.postLifecycle("pause"); h.bridge.postLifecycle("pause");
  assert.equal(h.messages.length, 0);
  task.resolve({ ok: true, json: async () => ({}) }); await hello;
  assert.deepEqual(h.messages.map(m => m.type), ["gamewars:init", "gamewars:lifecycle"]);
  assert.equal(h.messages[1].state, "pause");
  h.bridge.postLifecycle("pause"); h.bridge.postLifecycle("resume"); h.bridge.postLifecycle("resume");
  assert.equal(h.messages.length, 3);
  h.bridge.unmountActivePlaySession();
});

test("R5 隐藏窗口完成初始化不会启动后台游戏", async () => {
  const h = harness({ visible: false });
  await h.bridge.startPlay(false); await h.hello();
  assert.equal(h.messages[1].state, "pause");
  h.bridge.unmountActivePlaySession();
});

test("R6 卸载立即 abort 预设请求并清空看门狗，不误退出新会话", async () => {
  let signal;
  const h = harness({ fetcher: (_url, options) => new Promise((_resolve, reject) => {
    signal = options.signal;
    signal.addEventListener("abort", () => reject(new Error("aborted")));
  }) });
  await h.bridge.startPlay(false);
  const hello = h.hello();
  assert.equal(h.timers.size, 2);
  h.bridge.unmountActivePlaySession();
  await hello;
  assert.equal(signal.aborted, true);
  assert.equal(h.timers.size, 0);
  assert.equal(h.messages.length, 0);
  assert.equal(h.calls.includes("gamewars_exit_play"), false);
});

test("R11 桌面端握手并发预读 progress 存档槽注入 context.initialSave", async () => {
  const h = harness({
    savedProgress: { slot: "progress", revision: 3, data: { bestScore: 42800 } },
    fetcher: async () => ({ ok: true, json: async () => ({ sliceId: "boss-1" }) }),
  });
  await h.bridge.startPlay(false);
  await h.hello();
  assert.equal(h.messages[0].type, "gamewars:init");
  assert.deepEqual(h.messages[0].context.initialSave, { bestScore: 42800 });
  assert.deepEqual(h.messages[0].context.preset, { sliceId: "boss-1" });
  h.bridge.unmountActivePlaySession();
});
