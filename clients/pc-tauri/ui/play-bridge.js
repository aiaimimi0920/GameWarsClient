const PROTOCOL = "gamewars-bridge-v1";

function generateDocToken() {
  if (typeof crypto?.randomUUID === "function") return crypto.randomUUID();
  const buf = new Uint8Array(16);
  crypto.getRandomValues(buf);
  return Array.from(buf, (b) => b.toString(16).padStart(2, "0")).join("");
}

/**
 * PC 桌面端游戏沙箱运行态桥接控制器：
 * - 入口 URL Fragment 携带单次 `#gamewarsBoot=<bootToken>`，仅允许首帧入口文档完成唯一一次 `gamewars:sdk-hello`；
 * - 握手成功后建立文档独占 `MessageChannel` (`MessagePort`) 并签发内存态 `docToken`，所有 `ready/save/load/lifecycle`
 *   均脱离跨导航可复用的 `WindowProxy`，在 iframe 文档卸载或导航时自动断连；
 * - 所有状态切换经过串行队列 `enqueuePlayTransition`，存档读写强制携带后端核验的 `sessionId`。
 */
export function createDesktopPlayBridge({
  el,
  invoke,
  vfsUrl,
  paintStatus,
  setBanner,
  releaseStageVideoDecoder,
  isStageVisible,
}) {
  let activePlaySession = null;
  let playTransitionChain = Promise.resolve();

  function enqueuePlayTransition(taskFn) {
    const next = playTransitionChain.then(taskFn, taskFn);
    playTransitionChain = next.catch(() => {});
    return next;
  }

  function hasActiveSession() {
    return Boolean(activePlaySession && !activePlaySession.closed);
  }

  function postLifecycle(state) {
    if (!activePlaySession || activePlaySession.closed) return;
    activePlaySession.lifecycle = state;
    if (!activePlaySession.initialized || !activePlaySession.port || activePlaySession.sentLifecycle === state) return;
    activePlaySession.port.postMessage({
      protocol: PROTOCOL,
      sessionId: activePlaySession.sessionId,
      type: "gamewars:lifecycle",
      state,
    });
    activePlaySession.sentLifecycle = state;
  }

  function unmountActivePlaySession() {
    if (activePlaySession) {
      activePlaySession.closed = true;
      clearTimeout(activePlaySession.bootTimer);
      clearTimeout(activePlaySession.presetTimer);
      activePlaySession.presetAbort.abort();
      if (activePlaySession.port) {
        try {
          activePlaySession.port.onmessage = null;
          activePlaySession.port.close();
        } catch {
          // ignore
        }
        activePlaySession.port = null;
      }
      activePlaySession.iframeEl?.setAttribute("src", "about:blank");
      activePlaySession = null;
    }
    el("iframe-host").replaceChildren();
    el("iframe-host").hidden = true;
    el("edge-capsule").hidden = true;
    delete el("stage-viewport").dataset.playing;
    delete el("stage-viewport").dataset.ready;
  }

  function handleBootFailure(session, reason) {
    return enqueuePlayTransition(async () => {
      if (!session || session.closed || activePlaySession !== session) return;
      unmountActivePlaySession();
      const snap = await invoke("gamewars_exit_play", { sessionId: session.sessionId }).catch(
        () => null,
      );
      if (snap) paintStatus(snap);
      setBanner(`游戏启动未完成（已自动退回短片流）：${reason}`);
    });
  }

  async function handlePortMessage(captured, msg) {
    const isStillCurrent = () =>
      activePlaySession === captured && !captured.closed && captured.port != null;
    if (
      !isStillCurrent() ||
      !captured.bootstrapped ||
      !msg ||
      typeof msg !== "object" ||
      msg.protocol !== PROTOCOL ||
      typeof msg.type !== "string" ||
      msg.sessionId !== captured.sessionId ||
      msg.docToken !== captured.docToken
    ) {
      return;
    }

    const replyOverPort = (payload) => {
      if (!isStillCurrent()) return;
      captured.port.postMessage({
        protocol: PROTOCOL,
        sessionId: captured.sessionId,
        ...payload,
      });
    };

    if (msg.type === "gamewars:boot-error") {
      await handleBootFailure(captured, String(msg.reason || "游戏脚本报告初始化异常"));
      return;
    }

    if (msg.type === "gamewars:ready") {
      if (captured.ready || captured.readyPending) return;
      captured.readyPending = true;
      try {
        await invoke("gamewars_mark_ready", { sessionId: captured.sessionId });
      } catch {
        captured.readyPending = false;
        return;
      }
      if (!isStillCurrent()) return;
      captured.readyPending = false;
      captured.ready = true;
      clearTimeout(captured.bootTimer);
      el("stage-viewport").dataset.ready = "true";
      releaseStageVideoDecoder();
      if (isStageVisible()) captured.iframeEl.focus?.();
      setBanner(`《${captured.gameTitle}》首帧渲染就绪（0 黑屏切换完成，20GB VFS 实时供流中）`);
      return;
    }

    if (msg.type === "gamewars:save" && typeof msg.reqId === "string") {
      const slot = String(msg.slot || "progress").slice(0, 64);
      try {
        const rec = await invoke("gamewars_save_session_slot", {
          sessionId: captured.sessionId,
          slot,
          data: msg.data ?? {},
        });
        if (!isStillCurrent()) return;
        const latestSnap = await invoke("gamewars_get_status");
        if (isStillCurrent()) paintStatus(latestSnap);
        const syncHint =
          rec.syncState === "syncedCloud"
            ? `已同步云端 (rev ${rec.revision})`
            : rec.syncState === "pendingCloud"
              ? "已保存本地（网络离线待云同步）"
              : `已写入本地访客存档 (rev ${rec.revision})`;
        setBanner(`存档完成：${syncHint}`);
        replyOverPort({
          type: "gamewars:save:ack",
          reqId: msg.reqId,
          ok: true,
          revision: rec.revision,
          syncState: rec.syncState,
        });
      } catch (err) {
        replyOverPort({ type: "gamewars:save:ack", reqId: msg.reqId, ok: false, error: String(err) });
        setBanner(`存档冲突或会话已失效：${err}`);
      }
      return;
    }

    if (msg.type === "gamewars:load" && typeof msg.reqId === "string") {
      const slot = String(msg.slot || "progress").slice(0, 64);
      try {
        const rec = await invoke("gamewars_load_session_slot", {
          sessionId: captured.sessionId,
          slot,
        });
        replyOverPort({
          type: "gamewars:load:ack",
          reqId: msg.reqId,
          ok: true,
          slot,
          revision: rec?.revision || 0,
          data: rec?.data ?? null,
        });
      } catch (err) {
        replyOverPort({ type: "gamewars:load:ack", reqId: msg.reqId, ok: false, error: String(err) });
      }
      return;
    }

    if (msg.type === "gamewars:delete-save" && typeof msg.reqId === "string") {
      const slot = String(msg.slot || "progress").slice(0, 64);
      try {
        const deleted = await invoke("gamewars_delete_session_slot", {
          sessionId: captured.sessionId,
          slot,
        });
        if (isStillCurrent()) paintStatus(await invoke("gamewars_get_status"));
        replyOverPort({
          type: "gamewars:delete-save:ack",
          reqId: msg.reqId,
          ok: true,
          slot,
          deleted: Boolean(deleted),
        });
      } catch (err) {
        replyOverPort({
          type: "gamewars:delete-save:ack",
          reqId: msg.reqId,
          ok: false,
          error: String(err),
        });
      }
      return;
    }

    if (msg.type === "gamewars:list-saves" && typeof msg.reqId === "string") {
      try {
        const list = await invoke("gamewars_list_session_saves", {
          sessionId: captured.sessionId,
        });
        replyOverPort({
          type: "gamewars:list-saves:ack",
          reqId: msg.reqId,
          ok: true,
          items: (list || []).map((r) => ({
            slot: r.slot,
            revision: r.revision,
            updatedAt: r.updatedAtMs,
          })),
        });
      } catch (err) {
        replyOverPort({
          type: "gamewars:list-saves:ack",
          reqId: msg.reqId,
          ok: false,
          error: String(err),
        });
      }
    }
  }

  window.addEventListener("message", async (event) => {
    const captured = activePlaySession;
    if (
      !captured ||
      captured.closed ||
      captured.bootstrapped ||
      !captured.iframeEl.contentWindow ||
      event.source !== captured.iframeEl.contentWindow
    ) {
      return;
    }
    const msg = event.data;
    const handshakePort = event.ports && event.ports[0];
    if (
      !msg ||
      typeof msg !== "object" ||
      msg.protocol !== PROTOCOL ||
      msg.type !== "gamewars:sdk-hello" ||
      typeof msg.bootToken !== "string" ||
      msg.bootToken.length === 0 ||
      msg.bootToken !== captured.bootToken ||
      !handshakePort
    ) {
      return;
    }
    // 在同步事件帧立即认领握手文档自身创建的 MessagePort，即便随后异步加载预设期间发生 iframe 导航，
    // 新文档也绝无可能接管旧文档的自有端口或收到 gamewars:init / docToken！
    captured.bootstrapped = true;
    captured.port = handshakePort;
    handshakePort.onmessage = (portEvt) => {
      void handlePortMessage(captured, portEvt.data);
    };
    if (typeof handshakePort.start === "function") {
      handshakePort.start();
    }

    const saveTask = invoke("gamewars_load_session_slot", {
      sessionId: captured.sessionId,
      slot: "progress",
    }).catch(() => null);

    let preset = null;
    if (captured.mode === "slice" && captured.presetPath) {
      captured.presetTimer = setTimeout(() => captured.presetAbort.abort(), 3000);
      try {
        const r = await fetch(vfsUrl(captured.publicationId, captured.presetPath), {
          signal: captured.presetAbort.signal,
        });
        if (!r.ok) {
          await handleBootFailure(captured, `加载爽点预设失败 (${r.status})`);
          return;
        }
        preset = await r.json();
      } catch (err) {
        if (captured.closed || activePlaySession !== captured) return;
        await handleBootFailure(captured, `加载爽点预设异常 (${err.message || err})`);
        return;
      } finally {
        clearTimeout(captured.presetTimer);
      }
    }
    const savedProgress = await saveTask;
    if (activePlaySession !== captured || captured.closed || captured.port !== handshakePort) {
      return;
    }

    handshakePort.postMessage({
      protocol: PROTOCOL,
      sessionId: captured.sessionId,
      docToken: captured.docToken,
      type: "gamewars:init",
      context: {
        sessionId: captured.sessionId,
        mode: captured.mode,
        sliceId: captured.mode === "full" ? "" : captured.sliceId,
        sliceTitle: captured.sliceTitle,
        loadoutTags: captured.mode === "full" ? [] : captured.loadoutTags,
        presetPath: captured.presetPath,
        preset,
        initialSave: savedProgress?.data ?? null,
      },
    });
    captured.initialized = true;
    postLifecycle(captured.lifecycle || (isStageVisible() ? "resume" : "pause"));
  });

  function startPlay(fullCampaign) {
    return enqueuePlayTransition(async () => {
      unmountActivePlaySession();
      const fullSnap = await invoke("gamewars_enter_play", { fullCampaign });
      paintStatus(fullSnap);

      const ticket = fullSnap.feed?.activeTicket;
      const game = fullSnap.feed?.currentGame;
      if (!ticket || !game || !ticket.bootToken) return;

      el("stage-video").pause?.();

      const viewport = el("stage-viewport");
      viewport.dataset.playing = "true";
      el("iframe-host").hidden = false;
      el("edge-capsule").hidden = false;

      const iframe = document.createElement("iframe");
      iframe.setAttribute("sandbox", "allow-scripts");
      iframe.setAttribute("allow", "autoplay; fullscreen; gamepad");
      const mode = ticket.mode === "full" ? "full" : "slice";
      iframe.setAttribute(
        "src",
        `${vfsUrl(ticket.publicationId, ticket.entryPath)}?gamewarsHosted=1&mode=${mode}&slice=${encodeURIComponent(ticket.sliceId || "")}#gamewarsBoot=${encodeURIComponent(ticket.bootToken)}`,
      );

      const mountSession = {
        sessionId: ticket.sessionId,
        bootToken: ticket.bootToken,
        docToken: generateDocToken(),
        bootstrapped: false,
        initialized: false,
        lifecycle: null,
        sentLifecycle: null,
        ready: false,
        readyPending: false,
        presetAbort: new AbortController(),
        presetTimer: 0,
        port: null,
        generation: ticket.generation,
        publicationId: ticket.publicationId,
        gameId: ticket.gameId,
        gameTitle: game.title,
        mode,
        sliceId: ticket.sliceId || "",
        sliceTitle: ticket.sliceTitle || "",
        loadoutTags: Array.isArray(ticket.loadoutTags) ? [...ticket.loadoutTags] : [],
        presetPath: ticket.presetPath || "",
        iframeEl: iframe,
        closed: false,
        bootTimer: 0,
      };

      mountSession.bootTimer = setTimeout(() => {
        void handleBootFailure(mountSession, "首帧超时（6 秒内未收到 gamewars:ready）");
      }, 6000);

      activePlaySession = mountSession;
      el("iframe-host").replaceChildren(iframe);
      setBanner(
        fullCampaign
          ? `已启动《${game.title}》完整战役模式（后台预下载已熔断）`
          : `正在直达《${game.title}》爽点场景并注入承诺装备…`,
      );
    });
  }

  function exitPlayToFeed() {
    return enqueuePlayTransition(async () => {
      const sid = activePlaySession?.sessionId || null;
      unmountActivePlaySession();
      paintStatus(await invoke("gamewars_exit_play", { sessionId: sid }));
      el("btn-play-slice")?.focus?.();
      setBanner("已退回短片流并销毁游戏沙箱实例。");
    });
  }

  return {
    enqueuePlayTransition,
    hasActiveSession,
    postLifecycle,
    unmountActivePlaySession,
    startPlay,
    exitPlayToFeed,
  };
}
