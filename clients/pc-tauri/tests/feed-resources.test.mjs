import assert from "node:assert/strict";
import test from "node:test";
import { createFeedView } from "../ui/feed-view.mjs";
import { createFeedMedia } from "../ui/feed-media.mjs";
import { element, elements, deferred, settle } from "./ui-fixture.mjs";

test("R1 相同快照不重建节点，切片复用按钮，内容变化与清空仍生效", () => {
  const { el, nodes } = elements();
  const selections = [];
  const view = createFeedView({ el, node: (_tag, text) => element(text), fmtBytes: String, selectClip: i => selections.push(i) });
  const clips = [{ kind: "climaxSlice", title: "A", loadoutTags: ["剑"], preloadBytes: 1 }, { kind: "overview", title: "B" }];
  const feed = { gameIndex: 0, clipIndex: 0, totalGames: 1, currentGame: { publicationId: "p", gameId: "g", title: "游戏", label: "v1", clips, totalBytes: 10 }, currentClip: clips[0] };
  const cache = { usedBytes: 1, quotaBytes: 20, blobCount: 1, pinnedBlobCount: 0, permanentSaveCount: 0 };
  view.render(feed); view.renderCache(cache);
  const counts = [...nodes.values()].map(n => n.replacements);
  const button = el("clip-pills").children[0];
  for (let i = 0; i < 100; i++) { view.render(structuredClone(feed)); view.renderCache({ ...cache }); }
  assert.deepEqual([...nodes.values()].map(n => n.replacements), counts);
  view.render({ ...feed, clipIndex: 1, currentClip: clips[1] });
  assert.equal(el("clip-pills").children[0], button);
  assert.equal(button.getAttribute("aria-pressed"), "false");
  el("clip-pills").children[1].events.get("click")();
  assert.deepEqual(selections, [1]);
  view.renderCache({ ...cache, blobCount: 2 });
  assert.equal(el("cache-stats-grid").replacements, 2);
  view.render({ currentGame: null, currentClip: null });
  assert.equal(el("clip-pills").children.length, 0);
  view.render(feed);
  assert.equal(el("clip-pills").children.length, 2);
});

function mediaHarness(prewarm = async () => {}) {
  const video = element();
  const calls = { play: 0, pause: 0, load: 0 };
  video.play = () => { calls.play++; return Promise.resolve(); };
  video.pause = () => { calls.pause++; };
  video.load = () => { calls.load++; };
  const errors = [];
  const media = createFeedMedia({ video, prewarm, onError: e => errors.push(e) });
  return { media, video, calls, errors };
}

test("R2 重绘不重复 play，暂停/释放后恢复，迟到拒绝不污染新播放", async () => {
  const h = mediaHarness();
  const old = deferred();
  h.video.play = () => { h.calls.play++; return h.calls.play === 1 ? old.promise : Promise.resolve(); };
  for (let i = 0; i < 100; i++) h.media.show("a");
  assert.equal(h.calls.play, 1);
  h.media.show("b");
  old.reject(new Error("old playback"));
  await settle();
  h.media.show("b");
  assert.equal(h.calls.play, 2);
  h.media.pause(); h.media.show("b");
  assert.equal(h.calls.play, 3);
  h.media.release(); h.media.release();
  assert.equal(h.calls.load, 1);
  assert.equal(h.video.hasAttribute("src"), false);
});

test("R3 预热最多一个 IPC 在途，快速切卡合并为一次最新意图", async () => {
  const requests = [];
  const h = mediaHarness(() => { const task = deferred(); requests.push(task); return task.promise; });
  h.media.show("a", "card-a");
  for (let i = 0; i < 100; i++) h.media.show(`clip-${i}`, `card-${i}`);
  assert.equal(requests.length, 1);
  requests[0].resolve(); await settle();
  assert.equal(requests.length, 2);
  requests[1].resolve(); await settle();
  assert.equal(requests.length, 2);
  h.media.show("clip-99", "other-card-same-url");
  assert.equal(requests.length, 3);
  h.media.show("next"); h.media.release();
  requests[2].reject(new Error("offline")); await settle();
  assert.equal(requests.length, 3);
  assert.equal(h.errors.length, 1);
});
