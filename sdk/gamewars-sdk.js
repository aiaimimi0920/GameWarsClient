(function (global) {
  "use strict";

  const PROTOCOL = "gamewars-bridge-v1";
  const lifecycleListeners = new Set();
  const pendingRequests = new Map();
  let reqCounter = 0;
  let contextPromise = null;
  let resolveContext = null;
  let rejectContext = null;
  let resolvedContext = null;
  let contextLocked = false;
  let boundSessionId = "";
  let boundDocToken = "";
  let boundPort = null;
  let pendingHelloPort = null;
  let readySent = false;
  let pageClosed = false;
  let lastLifecycle = null;

  // 同步提取一次性启动令牌并尝试从地址栏抹除；PC 宿主侧同步执行单次消费锁，重放无效
  let initialBootToken = "";
  let hadInitialBootToken = false;
  if (typeof global.location?.hash === "string" && global.location.hash.length > 1) {
    const hashParams = new URLSearchParams(global.location.hash.slice(1));
    const rawBoot = hashParams.get("gamewarsBoot");
    if (rawBoot) {
      initialBootToken = rawBoot;
      hadInitialBootToken = true;
      hashParams.delete("gamewarsBoot");
      const rest = hashParams.toString();
      if (typeof global.history?.replaceState === "function") {
        try {
          const cleanUrl =
            global.location.pathname + global.location.search + (rest ? `#${rest}` : "");
          global.history.replaceState(null, "", cleanUrl);
        } catch {
          // 无 allow-same-origin 的 opaque sandbox iframe 禁用 replaceState，依靠单次握手端口锁定
        }
      }
    }
  }

  function detectTransport() {
    // 1. AndroidX WebViewCompat.addWebMessageListener 安全隔离通道（强制 String JSON + ReplyProxy 实例绑定）
    const androidWml = global.GameWarsAndroidBridge;
    if (androidWml && typeof androidWml.postMessage === "function") {
      return {
        kind: "android-wml",
        send(obj) {
          androidWml.postMessage(JSON.stringify(obj));
          return true;
        },
      };
    }
    // 2. 兼容层自定义桥
    if (global.__GAMEWARS_NATIVE__ && typeof global.__GAMEWARS_NATIVE__.invoke === "function") {
      return {
        kind: "native-json",
        send(obj) {
          global.__GAMEWARS_NATIVE__.invoke(JSON.stringify(obj));
          return true;
        },
      };
    }
    // 3. iOS / iPadOS WKWebView WKScriptMessageHandlerWithReply 文档级 Promise 回包通道
    const wk = global.webkit?.messageHandlers?.gamewars;
    if (wk && typeof wk.postMessage === "function") {
      return {
        kind: "ios-wk",
        send(obj) {
          const maybePromise = wk.postMessage(obj);
          if (maybePromise && typeof maybePromise.then === "function") {
            maybePromise.then(
              (reply) => {
                if (reply) handleVerifiedHostMessage(reply, "ios-reply");
              },
              (err) => {
                const errMsg = String(err?.message || err || "GAMEWARS_IOS_BRIDGE_REJECTED");
                if (obj && typeof obj.reqId === "string") {
                  const ackMap = {
                    "gamewars:save": "gamewars:save:ack",
                    "gamewars:load": "gamewars:load:ack",
                    "gamewars:delete-save": "gamewars:delete-save:ack",
                    "gamewars:list-saves": "gamewars:list-saves:ack",
                  };
                  handleVerifiedHostMessage(
                    {
                      protocol: PROTOCOL,
                      sessionId: boundSessionId,
                      type: ackMap[obj.type] || "gamewars:load:ack",
                      reqId: obj.reqId,
                      ok: false,
                      error: errMsg,
                    },
                    "ios-reply",
                  );
                } else if (obj?.type === "gamewars:sdk-hello" && rejectContext && !contextLocked) {
                  contextLocked = true;
                  rejectContext(new Error(errMsg));
                }
              },
            );
          }
          return true;
        },
      };
    }
    // 4. PC Tauri 2 / Web 父窗口通道：握手时由当前入口文档创建 MessageChannel 并转交 port2，首帧 init 直接在文档自有 port1 接收
    if (global.parent && global.parent !== global) {
      return {
        kind: "parent-window",
        send(obj, transferList) {
          if (boundPort) {
            boundPort.postMessage(obj);
            return true;
          }
          if (Array.isArray(transferList) && transferList.length > 0) {
            global.parent.postMessage(obj, "*", transferList);
          } else {
            global.parent.postMessage(obj, "*");
          }
          return true;
        },
      };
    }
    return null;
  }

  const transport = detectTransport();

  function isHostedEnvironment() {
    if (transport && transport.kind !== "parent-window") return true;
    const params = new URLSearchParams(global.location?.search || "");
    if (params.get("gamewarsHosted") === "1") return true;
    return Boolean(transport && transport.kind === "parent-window");
  }

  function closePendingHelloPort() {
    if (pendingHelloPort) {
      try {
        pendingHelloPort.onmessage = null;
        pendingHelloPort.close();
      } catch {
        // ignore
      }
      pendingHelloPort = null;
    }
  }

  function postToHost(payload, isBootstrap = false) {
    if (pageClosed) return false;
    if (!transport) return false;
    if (isBootstrap) {
      const bootTok = initialBootToken;
      initialBootToken = "";
      const helloMsg = {
        ...payload,
        protocol: PROTOCOL,
        ...(bootTok ? { bootToken: bootTok } : {}),
      };
      if (transport.kind === "parent-window" && typeof MessageChannel === "function") {
        closePendingHelloPort();
        const channel = new MessageChannel();
        pendingHelloPort = channel.port1;
        pendingHelloPort.onmessage = (evt) =>
          handleVerifiedHostMessage(evt?.data, "dedicated-port");
        if (typeof pendingHelloPort.start === "function") {
          pendingHelloPort.start();
        }
        return transport.send(helloMsg, [channel.port2]);
      }
      return transport.send(helloMsg);
    }
    if (!boundSessionId && payload?.type !== "gamewars:boot-error") {
      return false;
    }
    if (transport.kind === "parent-window" && hadInitialBootToken && !boundPort) {
      return false;
    }
    const message = {
      ...payload,
      protocol: PROTOCOL,
      ...(boundSessionId ? { sessionId: boundSessionId } : {}),
      ...(boundDocToken ? { docToken: boundDocToken } : {}),
    };
    return transport.send(message);
  }

  function parseIncoming(raw) {
    if (typeof raw === "string") {
      try {
        return JSON.parse(raw);
      } catch {
        return null;
      }
    }
    return raw && typeof raw === "object" ? raw : null;
  }

  function handleVerifiedHostMessage(raw, sourceKind) {
    if (pageClosed) return;
    const data = parseIncoming(raw);
    if (!data || data.protocol !== PROTOCOL || typeof data.type !== "string") return;

    if (data.type === "gamewars:init") {
      if (contextLocked) return;
      // 携带 #gamewarsBoot 的桌面原生容器仅接受通过握手文档自有 MessagePort 返回的 init，杜绝跨导航 WindowProxy 投递
      if (
        transport?.kind === "parent-window" &&
        hadInitialBootToken &&
        sourceKind !== "dedicated-port"
      ) {
        return;
      }
      const incomingSid =
        typeof data.sessionId === "string" && data.sessionId.length > 0
          ? data.sessionId
          : typeof data.context?.sessionId === "string" && data.context.sessionId.length > 0
            ? data.context.sessionId
            : "";
      if (isHostedEnvironment() && !incomingSid) {
        return;
      }
      if (hadInitialBootToken && (typeof data.docToken !== "string" || !data.docToken)) {
        return;
      }
      contextLocked = true;
      boundSessionId = incomingSid;
      if (typeof data.docToken === "string" && data.docToken.length > 0) {
        boundDocToken = data.docToken;
      }
      if (sourceKind === "dedicated-port" && pendingHelloPort) {
        boundPort = pendingHelloPort;
        pendingHelloPort = null;
      } else {
        closePendingHelloPort();
      }
      resolvedContext = Object.freeze(normalizeContext(data.context));
      if (resolveContext) resolveContext(resolvedContext);
      return;
    }

    if (!boundSessionId || data.sessionId !== boundSessionId) {
      return;
    }

    if (data.type === "gamewars:lifecycle") {
      if (data.state !== "pause" && data.state !== "resume") return;
      if (lastLifecycle === data.state) return;
      lastLifecycle = data.state;
      for (const listener of lifecycleListeners) {
        try {
          listener({ state: data.state === "pause" ? "pause" : "resume" });
        } catch {
          // 单个监听器异常不影响其余监听器
        }
      }
      return;
    }

    if (
      (data.type === "gamewars:save:ack" ||
        data.type === "gamewars:load:ack" ||
        data.type === "gamewars:delete-save:ack" ||
        data.type === "gamewars:list-saves:ack") &&
      typeof data.reqId === "string"
    ) {
      const pending = pendingRequests.get(data.reqId);
      if (!pending || pending.expectedAckType !== data.type) return;
      pendingRequests.delete(data.reqId);
      clearTimeout(pending.timer);
      if (data.ok !== true) {
        pending.reject(new Error(String(data.error || "GAMEWARS_BRIDGE_IO_FAILED")));
      } else {
        pending.resolve(data);
      }
    }
  }

  function normalizeContext(raw) {
    const mode =
      raw?.mode === "full" || raw?.mode === "continue" || raw?.mode === "slice"
        ? raw.mode
        : "slice";
    return {
      sessionId: typeof raw?.sessionId === "string" ? raw.sessionId : boundSessionId,
      mode,
      sliceId: typeof raw?.sliceId === "string" ? raw.sliceId : "",
      sliceTitle: typeof raw?.sliceTitle === "string" ? raw.sliceTitle : "",
      loadoutTags: Object.freeze(
        Array.isArray(raw?.loadoutTags) ? raw.loadoutTags.map(String) : [],
      ),
      presetPath: typeof raw?.presetPath === "string" ? raw.presetPath : "",
      preset: raw?.preset && typeof raw.preset === "object" ? raw.preset : null,
      initialSave: raw?.initialSave ?? null,
      initialSaveSlot: raw?.initialSaveSlot === "progress" ? "progress" : null,
    };
  }

  function fallbackStandaloneContext() {
    const params = new URLSearchParams(global.location?.search || "");
    return Object.freeze(
      normalizeContext({
        mode: params.get("mode") || "slice",
        sliceId: params.get("slice") || "",
        presetPath: params.get("preset") || "",
      }),
    );
  }

  if (transport?.kind === "android-wml") {
    const wml = global.GameWarsAndroidBridge;
    if (typeof wml.addEventListener === "function") {
      wml.addEventListener("message", (evt) => handleVerifiedHostMessage(evt?.data, "android-wml"));
    } else {
      wml.onmessage = (evt) => handleVerifiedHostMessage(evt?.data, "android-wml");
    }
  } else if (transport?.kind === "ios-wk" || transport?.kind === "native-json") {
    Object.defineProperty(global, "__gamewarsDeliverNativeMessage", {
      value: (msg) => {
        const parsed = parseIncoming(msg);
        if (transport.kind === "ios-wk" && parsed && parsed.type !== "gamewars:lifecycle") {
          return;
        }
        handleVerifiedHostMessage(parsed, transport.kind);
      },
      writable: false,
      configurable: false,
    });
  } else if (typeof global.addEventListener === "function") {
    global.addEventListener("message", (event) => {
      if (boundPort || hadInitialBootToken) return;
      if (!global.parent || global.parent === global || event.source !== global.parent) return;
      handleVerifiedHostMessage(event.data, "parent-window");
    });
  }

  const memoryFallbackSaves = new Map();

  function clearAllPending(reason) {
    pageClosed = true;
    if (!contextLocked) {
      contextLocked = true;
      if (rejectContext) rejectContext(new Error(reason));
    }
    for (const [id, entry] of pendingRequests.entries()) {
      clearTimeout(entry.timer);
      entry.reject(new Error(reason));
      pendingRequests.delete(id);
    }
    closePendingHelloPort();
    if (boundPort && typeof boundPort.close === "function") {
      try {
        boundPort.onmessage = null;
        boundPort.close();
      } catch {
        // ignore
      }
      boundPort = null;
    }
  }

  if (typeof global.addEventListener === "function") {
    global.addEventListener("pagehide", () => clearAllPending("GAMEWARS_PAGE_UNLOADED"));
  }

  function requestHost(type, expectedAckType, payload, fallbackFn) {
    if (pageClosed) return Promise.reject(new Error("GAMEWARS_PAGE_UNLOADED"));
    if (!transport && !isHostedEnvironment()) {
      return Promise.resolve().then(fallbackFn);
    }
    if (!boundSessionId) {
      return Promise.reject(new Error("GAMEWARS_SESSION_NOT_BOOTSTRAPPED"));
    }
    const reqId = `req_${++reqCounter}_${Date.now()}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (pendingRequests.delete(reqId)) {
          reject(new Error("GAMEWARS_BRIDGE_TIMEOUT"));
        }
      }, 8000);
      pendingRequests.set(reqId, { expectedAckType, resolve, reject, timer });
      try {
        if (!postToHost({ type, reqId, ...payload }, false)) {
          clearTimeout(timer);
          pendingRequests.delete(reqId);
          reject(new Error("GAMEWARS_BRIDGE_SEND_REJECTED"));
        }
      } catch (err) {
        clearTimeout(timer);
        pendingRequests.delete(reqId);
        reject(err);
      }
    });
  }

  const GameWarsSDK = {
    version: "1.4.0",
    getLaunchContext() {
      if (pageClosed) return Promise.reject(new Error("GAMEWARS_PAGE_UNLOADED"));
      if (resolvedContext) return Promise.resolve(resolvedContext);
      if (!isHostedEnvironment()) {
        contextLocked = true;
        resolvedContext = global.__GAMEWARS_LAUNCH__
          ? Object.freeze(normalizeContext(global.__GAMEWARS_LAUNCH__))
          : fallbackStandaloneContext();
        return Promise.resolve(resolvedContext);
      }
      if (!contextPromise) {
        contextPromise = new Promise((resolve, reject) => {
          const timer = setTimeout(() => {
            if (!contextLocked) {
              contextLocked = true;
              closePendingHelloPort();
              const err = new Error("GAMEWARS_HOST_INIT_TIMEOUT");
              try {
                postToHost({ type: "gamewars:boot-error", reason: err.message }, false);
              } catch (sendError) {
                rejectContext(sendError);
                return;
              }
              rejectContext(err);
            }
          }, 4500);
          resolveContext = (ctx) => {
            clearTimeout(timer);
            resolveContext = rejectContext = null;
            resolve(ctx);
          };
          rejectContext = (err) => {
            clearTimeout(timer);
            resolveContext = rejectContext = null;
            reject(err);
          };
          try {
            const sent = postToHost({ type: "gamewars:sdk-hello" }, true);
            if (!sent && rejectContext) {
              contextLocked = true;
              closePendingHelloPort();
              rejectContext(new Error("GAMEWARS_BRIDGE_UNAVAILABLE"));
            }
          } catch (error) {
            contextLocked = true;
            closePendingHelloPort();
            if (rejectContext) rejectContext(error);
          }
        });
      }
      return contextPromise;
    },
    ready(detail = {}) {
      if (readySent) return;
      readySent = true;
      postToHost(
        {
          type: "gamewars:ready",
          sliceId: resolvedContext?.sliceId || detail.sliceId || "",
          mode: resolvedContext?.mode || detail.mode || "slice",
          timestamp: Date.now(),
        },
        false,
      );
    },
    reportBootError(error) {
      const reason = error instanceof Error ? error.message : String(error || "BOOT_FAILED");
      postToHost(
        {
          type: "gamewars:boot-error",
          reason: reason.slice(0, 240),
        },
        false,
      );
    },
    save(slot, data) {
      const safeSlot =
        String(slot || "progress")
          .replace(/[^a-zA-Z0-9_-]/g, "_")
          .slice(0, 64) || "progress";
      return requestHost("gamewars:save", "gamewars:save:ack", { slot: safeSlot, data }, () => {
        const current = memoryFallbackSaves.get(safeSlot) || { revision: 0 };
        const next = { revision: current.revision + 1, data };
        memoryFallbackSaves.set(safeSlot, next);
        return { ok: true, slot: safeSlot, revision: next.revision };
      });
    },
    load(slot) {
      const safeSlot =
        String(slot || "progress")
          .replace(/[^a-zA-Z0-9_-]/g, "_")
          .slice(0, 64) || "progress";
      return requestHost("gamewars:load", "gamewars:load:ack", { slot: safeSlot }, () => {
        const entry = memoryFallbackSaves.get(safeSlot);
        return {
          ok: true,
          slot: safeSlot,
          revision: entry ? entry.revision : 0,
          data: entry ? entry.data : null,
        };
      });
    },
    deleteSave(slot) {
      const safeSlot =
        String(slot || "progress")
          .replace(/[^a-zA-Z0-9_-]/g, "_")
          .slice(0, 64) || "progress";
      return requestHost(
        "gamewars:delete-save",
        "gamewars:delete-save:ack",
        { slot: safeSlot },
        () => ({
          ok: true,
          slot: safeSlot,
          deleted: memoryFallbackSaves.delete(safeSlot),
        }),
      );
    },
    listSaves() {
      return requestHost("gamewars:list-saves", "gamewars:list-saves:ack", {}, () => ({
        ok: true,
        items: [...memoryFallbackSaves.entries()].map(([slot, entry]) => ({
          slot,
          revision: entry.revision,
        })),
      }));
    },
    onLifecycle(callback) {
      if (typeof callback !== "function") return () => {};
      lifecycleListeners.add(callback);
      if (lastLifecycle !== null) {
        try { callback({ state: lastLifecycle }); } catch {
          // 与实时通知一致，单个监听器异常不阻断初始化。
        }
      }
      return () => lifecycleListeners.delete(callback);
    },
  };

  global.GameWarsSDK = Object.freeze(GameWarsSDK);
})(typeof window !== "undefined" ? window : globalThis);
