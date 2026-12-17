import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";

const source = readFileSync(new URL("../gamewars-sdk.js", import.meta.url), "utf8");
function harness({ failSend = false } = {}) {
  const events = new Map(), timers = new Map(), sent = [], ports = [];
  let seq = 0;
  class MessageChannel {
    constructor() {
      this.port1 = { start() {}, close() { this.closed = true; }, postMessage: m => sent.push(m) };
      this.port2 = {};
      ports.push(this.port1);
    }
  }
  const context = vm.createContext({
    URLSearchParams, MessageChannel,
    location: { hash: "#gamewarsBoot=boot", search: "?gamewarsHosted=1", pathname: "/index.html" },
    parent: { postMessage: m => { if (failSend) throw new Error("SEND_FAILED"); sent.push(m); } },
    addEventListener: (name, fn) => events.set(name, fn),
    setTimeout: fn => { timers.set(++seq, fn); return seq; },
    clearTimeout: id => timers.delete(id),
  });
  vm.runInContext(source, context);
  const deliver = (type, extra = {}) => ports[0].onmessage?.({ data: {
    protocol: "gamewars-bridge-v1", sessionId: "sid", docToken: "doc", type, ...extra,
  } });
  return { sdk: context.GameWarsSDK, timers, sent, ports, deliver,
    init: () => deliver("gamewars:init", { context: { sessionId: "sid", mode: "slice" } }),
    unload: () => events.get("pagehide")(),
    expire: () => { const callbacks = [...timers.values()]; timers.clear(); callbacks.forEach(fn => fn()); },
  };
}

test("R9 初始化中卸载立即拒绝并关闭端口和定时器", async () => {
  const h = harness();
  const promise = h.sdk.getLaunchContext();
  const rejected = assert.rejects(promise, /GAMEWARS_PAGE_UNLOADED/);
  h.unload(); await rejected;
  assert.equal(h.timers.size, 0);
  assert.equal(h.ports[0].closed, true);
  await assert.rejects(h.sdk.getLaunchContext(), /GAMEWARS_PAGE_UNLOADED/);
  await assert.rejects(h.sdk.load("progress"), /GAMEWARS_PAGE_UNLOADED/);
  assert.equal(h.sent.length, 1);
});

test("R9 握手发送异常立即清理，不留下超时任务", async () => {
  const h = harness({ failSend: true });
  await assert.rejects(h.sdk.getLaunchContext(), /SEND_FAILED/);
  assert.equal(h.timers.size, 0);
  assert.equal(h.ports[0].closed, true);
});

test("R9 初始化复用一个请求，成功后卸载拒绝待处理存档", async () => {
  const h = harness();
  const promise = h.sdk.getLaunchContext();
  assert.equal(h.sdk.getLaunchContext(), promise);
  h.init(); assert.equal((await promise).sessionId, "sid");
  assert.equal(h.timers.size, 0);
  const save = assert.rejects(h.sdk.save("progress", { score: 1 }), /GAMEWARS_PAGE_UNLOADED/);
  const load = assert.rejects(h.sdk.load("progress"), /GAMEWARS_PAGE_UNLOADED/);
  assert.equal(h.timers.size, 2);
  h.unload(); await Promise.all([save, load]);
  assert.equal(h.timers.size, 0);
  assert.equal(h.ports[0].closed, true);
});

test("R9 初始化超时仍明确失败且关闭握手端口", async () => {
  const h = harness();
  const rejected = assert.rejects(h.sdk.getLaunchContext(), /GAMEWARS_HOST_INIT_TIMEOUT/);
  h.expire(); await rejected;
  assert.equal(h.timers.size, 0);
  assert.equal(h.ports[0].closed, true);
});

test("R10 暂停补发给迟注册监听器，重复状态去重且保持会话校验", async () => {
  const h = harness();
  const promise = h.sdk.getLaunchContext(); h.init(); await promise;
  h.deliver("gamewars:lifecycle", { state: "pause" });
  const states = [];
  const unsubscribe = h.sdk.onLifecycle(e => states.push(e.state));
  assert.deepEqual(states, ["pause"]);
  h.deliver("gamewars:lifecycle", { state: "pause" });
  h.deliver("gamewars:lifecycle", { state: "resume", sessionId: "wrong" });
  h.deliver("gamewars:lifecycle", { state: "invalid" });
  assert.deepEqual(states, ["pause"]);
  h.sdk.onLifecycle(() => { throw new Error("listener failed"); });
  h.deliver("gamewars:lifecycle", { state: "resume" });
  assert.deepEqual(states, ["pause", "resume"]);
  unsubscribe(); h.deliver("gamewars:lifecycle", { state: "pause" });
  assert.deepEqual(states, ["pause", "resume"]);
  h.unload();
});

test("R11 listSaves 与 deleteSave 通过专属端口往返并在卸载时安全清理", async () => {
  const h = harness();
  const promise = h.sdk.getLaunchContext();
  h.init();
  await promise;
  assert.equal(h.sdk.version, "1.4.0");

  const listP = h.sdk.listSaves();
  const listReq = h.sent.at(-1);
  assert.equal(listReq.type, "gamewars:list-saves");
  h.deliver("gamewars:list-saves:ack", {
    reqId: listReq.reqId,
    ok: true,
    items: [{ slot: "progress", revision: 2 }],
  });
  assert.equal((await listP).items.length, 1);

  const delP = h.sdk.deleteSave("progress");
  const delReq = h.sent.at(-1);
  assert.equal(delReq.type, "gamewars:delete-save");
  assert.equal(delReq.slot, "progress");
  h.deliver("gamewars:delete-save:ack", {
    reqId: delReq.reqId,
    ok: true,
    slot: "progress",
    deleted: true,
  });
  assert.equal((await delP).deleted, true);
  h.unload();
});
