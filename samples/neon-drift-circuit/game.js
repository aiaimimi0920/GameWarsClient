(async function () {
  "use strict";

  const toastEl = document.getElementById("race-toast");
  let toastTimer = 0;
  function toast(msg) {
    if (!toastEl) return;
    toastEl.textContent = msg;
    toastEl.classList.add("visible");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("visible"), 2400);
  }

  try {
    const canvas = document.getElementById("road");
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) throw new Error("CANVAS_2D_UNAVAILABLE");

    const modeEl = document.getElementById("race-mode");
    const titleEl = document.getElementById("race-title");
    const tagsEl = document.getElementById("race-tags");
    const speedEl = document.getElementById("race-speed");
    const nitroEl = document.getElementById("race-nitro");
    const scoreEl = document.getElementById("race-score");
    const progressEl = document.getElementById("race-progress");
    const conditionEl = document.getElementById("race-condition");
    const bestEl = document.getElementById("race-best");
    const resultEl = document.getElementById("race-result");
    const controls = ["steer-left", "steer-right", "boost-nitro"].map(id => document.getElementById(id));

    async function loadJson(relPath) {
      const clean = String(relPath || "").replace(/^\.?\//, "");
      if (!clean || clean.includes("..")) throw new Error(`INVALID_ASSET_PATH:${relPath}`);
      const res = await fetch(`./${clean}`);
      if (!res.ok) throw new Error(`LOAD_FAILED:${clean}:${res.status}`);
      return res.json();
    }

    const launch = await window.GameWarsSDK.getLaunchContext();
    const targetPresetPath = launch.presetPath || "slices/final-hairpin-nitro.preset.json";
    const preset =
      launch.mode === "full"
        ? {
            sliceId: "full-grid",
            chunkPath: "chunks/track_hairpin.json",
            carModel: "入门双门街车（排位赛起点）",
            baseSpeedKmh: 165,
            boostSpeedKmh: 220,
            nitroCharges: 1,
            carColor: "#38bdf8",
            loadoutTags: ["完整巡回赛 · 第 1 圈发车格", "入门街车"],
          }
        : launch.preset || (await loadJson(targetPresetPath));

    if (!preset || typeof preset.chunkPath !== "string") {
      throw new Error("INVALID_PRESET_SCHEMA");
    }
    const track = await loadJson(preset.chunkPath);

    modeEl.textContent = launch.mode === "full" ? "完整巡回赛" : "爽点直达";
    titleEl.textContent = `${track.name} · ${preset.carModel}`;
    tagsEl.replaceChildren();
    for (const tag of launch.loadoutTags?.length ? launch.loadoutTags : preset.loadoutTags || []) {
      const span = document.createElement("span");
      span.textContent = tag;
      tagsEl.append(span);
    }

    const finishMeters = launch.mode === "full" ? 1200 : 1800;
    const roundSeconds = 30;
    function savedBest(data) {
      const value = data?.bestScore ?? 0;
      if (!Number.isFinite(value) || value < 0) throw new Error("INVALID_SAVED_BEST_SCORE");
      return Math.round(value);
    }
    const state = { paused: false, bestScore: savedBest(launch.initialSave) };
    const input = { left: false, right: false };
    function resetRun() {
      Object.assign(state, {
        outcome: "", laneX: 0, steer: 0, distance: 0, meters: 0, elapsedSec: 0,
        hull: 3, hurtRemainingSec: 0, driftChargeSec: 0, driftScore: 0,
        nitroCharges: preset.nitroCharges,
        nitroRemainingSec: launch.mode === "full" ? 0 : 1.6,
        rivals: [
          { offset: 320, lane: -0.45, color: "#fb7185" },
          { offset: 680, lane: 0.38, color: "#38bdf8" },
          { offset: 1020, lane: -0.1, color: "#facc15" },
        ],
      });
      clearInputs();
      resultEl.hidden = true;
      controls.forEach(button => { button.disabled = false; });
      clearTimeout(toastTimer);
      toastEl?.classList.remove("visible");
    }
    resetRun();

    if (launch.initialSave == null) {
      window.GameWarsSDK.load("best-run")
        .then((ack) => {
          state.bestScore = Math.max(state.bestScore, savedBest(ack?.data));
          syncHud(currentSpeed());
        })
        .catch(err => toast(`读取纪录失败：${err.message}`));
    }

    function text(el, value) {
      if (el.textContent !== value) el.textContent = value;
    }
    function currentSpeed() {
      if (state.outcome) return 0;
      return (state.nitroRemainingSec > 0 ? preset.boostSpeedKmh : preset.baseSpeedKmh)
        * (state.hurtRemainingSec > 0 ? 0.55 : 1);
    }
    function syncHud(speed) {
      text(speedEl, `${Math.round(speed)} km/h`);
      text(nitroEl, `氮气 ${"●".repeat(state.nitroCharges)}${"○".repeat(Math.max(0, 3 - state.nitroCharges))}`);
      text(scoreEl, `本局 ${Math.round(state.driftScore)} 分`);
      text(bestEl, `最佳 ${state.bestScore} 分`);
      text(progressEl, `${Math.floor(state.meters)} / ${finishMeters}m · 剩余 ${Math.ceil(Math.max(0, roundSeconds - state.elapsedSec))}s`);
      text(conditionEl, `车况 ${state.hull}/3 · 集气 ${Math.floor(state.driftChargeSec / 2.5 * 100)}%`);
    }

    function clearInputs() {
      input.left = false;
      input.right = false;
    }

    function finishRun(outcome) {
      if (state.outcome) return;
      state.outcome = outcome;
      state.bestScore = Math.max(state.bestScore, Math.round(state.driftScore));
      state.nitroRemainingSec = 0;
      clearInputs();
      controls.forEach(button => { button.disabled = true; });
      text(document.getElementById("race-result-title"), outcome);
      text(document.getElementById("race-result-summary"),
        `本局 ${Math.round(state.driftScore)} 分 · 行驶 ${Math.floor(state.meters)}m · 用时 ${state.elapsedSec.toFixed(1)}s`);
      resultEl.hidden = false;
    }

    function collide(reason) {
      if (state.outcome || state.hurtRemainingSec > 0) return;
      state.hull -= 1;
      state.hurtRemainingSec = 1.2;
      state.nitroRemainingSec = 0;
      state.driftChargeSec = 0;
      state.driftScore = Math.max(0, state.driftScore - 150);
      toast(`${reason}：减速、扣 150 分，车况 ${state.hull}/3`);
      if (state.hull === 0) finishRun("车辆损毁");
    }

    function activateNitro() {
      if (state.paused || state.outcome || state.nitroRemainingSec > 0.35) return;
      if (state.nitroCharges <= 0) {
        toast("氮气不足，请在赛道内漂移集气");
        return;
      }
      state.nitroCharges -= 1;
      state.nitroRemainingSec = 2.5;
      toast("紫焰双涡轮全开！");
    }

    window.addEventListener("keydown", (e) => {
      if (state.paused || state.outcome) return;
      if (e.code === "ArrowLeft" || e.code === "KeyA") input.left = true;
      if (e.code === "ArrowRight" || e.code === "KeyD") input.right = true;
      if (e.code === "Space" || e.code === "ArrowUp" || e.code === "KeyW") activateNitro();
    });
    window.addEventListener("keyup", (e) => {
      if (e.code === "ArrowLeft" || e.code === "KeyA") input.left = false;
      if (e.code === "ArrowRight" || e.code === "KeyD") input.right = false;
    });
    window.addEventListener("blur", clearInputs);

    function hold(id, key) {
      const el = document.getElementById(id);
      el.addEventListener("pointerdown", () => {
        if (!state.paused && !state.outcome) input[key] = true;
      });
      const up = () => {
        input[key] = false;
      };
      el.addEventListener("pointerup", up);
      el.addEventListener("pointercancel", up);
      el.addEventListener("pointerleave", up);
    }
    hold("steer-left", "left");
    hold("steer-right", "right");
    document.getElementById("boost-nitro").addEventListener("pointerdown", activateNitro);

    document.getElementById("race-save").addEventListener("click", async () => {
      try {
        state.bestScore = Math.max(state.bestScore, Math.round(state.driftScore));
        const ack = await window.GameWarsSDK.save("best-run", {
          bestScore: state.bestScore,
          sliceId: preset.sliceId,
        });
        syncHud(currentSpeed());
        toast(`漂移纪录已保存（rev ${ack.revision}）`);
      } catch (err) {
        toast(`存档失败：${err.message}`);
      }
    });
    document.getElementById("race-load").addEventListener("click", async () => {
      try {
        const ack = await window.GameWarsSDK.load("best-run");
        if (ack?.data) {
          state.bestScore = Math.max(state.bestScore, savedBest(ack.data));
          syncHud(currentSpeed());
          toast(`已读取最佳纪录（rev ${ack.revision} · ${state.bestScore} 分），本局分不变`);
        } else {
          toast("暂无已存漂移纪录");
        }
      } catch (err) {
        toast(`读档失败：${err.message}`);
      }
    });

    function step(dt) {
      if (state.outcome) return;
      dt = Math.min(dt, roundSeconds - state.elapsedSec);
      state.elapsedSec += dt;
      state.hurtRemainingSec = Math.max(0, state.hurtRemainingSec - dt);
      if (state.nitroRemainingSec > 0) {
        state.nitroRemainingSec = Math.max(0, state.nitroRemainingSec - dt);
      }
      const boosting = state.nitroRemainingSec > 0;
      const speed = currentSpeed();
      const stepScale = dt * 60;

      state.distance += speed * 0.14 * stepScale;
      state.meters = Math.min(finishMeters, state.meters + speed / 3.6 * dt);
      const curveIdx = Math.floor(state.distance / 900) % track.curves.length;
      const curve = track.curves[curveIdx];
      const targetSteer = (input.right ? 1 : 0) - (input.left ? 1 : 0);
      state.steer += (targetSteer - state.steer) * Math.min(1, 0.22 * stepScale);
      state.laneX = Math.max(
        -0.92,
        Math.min(0.92, state.laneX + (state.steer * 0.036 - curve * 0.01) * stepScale),
      );
      if (Math.abs(state.laneX) >= 0.88) {
        collide("擦撞护栏");
        state.laneX = Math.sign(state.laneX) * 0.8;
      }
      for (const rival of state.rivals) {
        const previous = rival.offset;
        rival.offset -= speed * 0.012 * stepScale;
        // 与画布投影在车身中心相遇处一致；扫过交点也算，避免高速穿透。
        if (previous >= 100 && rival.offset < 100
          && Math.abs(state.laneX * 220 - rival.lane * (70 + (1 - 100 / 1050) * 250)) < 56) {
          collide("碰撞车辆");
        }
        if (rival.offset < -120) {
          rival.offset = 1150;
          rival.lane = (Math.random() - 0.5) * 1.3;
        }
      }
      if (state.outcome) return;
      if (targetSteer !== 0 && Math.abs(state.steer) > 0.25
        && Math.abs(state.laneX) < 0.85 && state.hurtRemainingSec === 0) {
        state.driftScore += (boosting ? 8 : 4) * (1 + Math.abs(state.steer)) * stepScale;
        if (state.nitroCharges < 3) {
          state.driftChargeSec += dt;
          if (state.driftChargeSec >= 2.5) {
            state.nitroCharges += 1;
            state.driftChargeSec = state.nitroCharges === 3 ? 0 : state.driftChargeSec - 2.5;
            toast("有效漂移集气完成，补充一管氮气");
          }
        }
      }
      if (state.meters >= finishMeters) finishRun("冲线成功");
      else if (state.elapsedSec >= roundSeconds) finishRun("挑战超时");
    }

    function draw() {
      const boosting = state.nitroRemainingSec > 0;
      const speed = currentSpeed();
      const curveIdx = Math.floor(state.distance / 900) % track.curves.length;
      const curve = track.curves[curveIdx];
      syncHud(speed);

      ctx.fillStyle = "#090b16";
      ctx.fillRect(0, 0, 720, 1280);

      for (let y = 260; y < 1280; y += 24) {
        const p = (y - 260) / 1020;
        const halfW = 70 + p * 265;
        const center = 360 + Math.sin(p * 2.4 + state.distance * 0.004) * curve * (1 - p) * 150;
        const stripe = Math.floor((y + state.distance) / 48) % 2 === 0;
        ctx.fillStyle = stripe ? track.kerbColor : "#312e81";
        ctx.fillRect(center - halfW - 14, y, halfW * 2 + 28, 25);
        ctx.fillStyle = track.roadColor;
        ctx.fillRect(center - halfW, y, halfW * 2, 25);
        if (stripe) {
          ctx.fillStyle = "rgba(248, 250, 252, 0.55)";
          ctx.fillRect(center - 4, y, 8, 16);
        }
      }

      for (const rival of state.rivals) {
        if (rival.offset < 0 || rival.offset > 1050) continue;
        const p = 1 - rival.offset / 1050;
        const ry = 290 + p * 830;
        const halfW = 70 + p * 250;
        const rx = 360 + rival.lane * halfW;
        const rw = 24 + p * 44;
        const rh = 38 + p * 68;
        ctx.fillStyle = rival.color;
        ctx.fillRect(rx - rw / 2, ry - rh / 2, rw, rh);
      }

      const carX = 360 + state.laneX * 220;
      const carY = 1040;
      ctx.save();
      ctx.translate(carX, carY);
      ctx.rotate(state.steer * 0.24);
      if (boosting) {
        ctx.fillStyle = "#e879f9";
        ctx.beginPath();
        ctx.moveTo(-18, 54);
        ctx.lineTo(0, 118 + Math.random() * 26);
        ctx.lineTo(18, 54);
        ctx.closePath();
        ctx.fill();
      }
      ctx.fillStyle = preset.carColor;
      ctx.fillRect(-28, -52, 56, 104);
      ctx.fillStyle = "#0f172a";
      ctx.fillRect(-20, -24, 40, 36);
      ctx.fillStyle = "#f43f5e";
      ctx.fillRect(-24, 44, 16, 6);
      ctx.fillRect(8, 44, 16, 6);
      ctx.restore();
    }

    const FIXED_DT = 1 / 60;
    let rafId = 0;
    let lastTs = performance.now();
    let accumulator = FIXED_DT;
    let ready = false;

    function loop(now) {
      if (state.paused || state.outcome) {
        rafId = 0;
        return;
      }
      const elapsed = Math.min(0.1, Math.max(0, (now - lastTs) / 1000));
      lastTs = now;
      accumulator += elapsed;
      while (accumulator >= FIXED_DT) {
        step(FIXED_DT);
        accumulator -= FIXED_DT;
      }
      draw();
      if (!ready) {
        ready = true;
        window.GameWarsSDK.ready({ sliceId: preset.sliceId, mode: launch.mode });
      }
      rafId = state.outcome ? 0 : requestAnimationFrame(loop);
    }

    document.getElementById("race-retry").addEventListener("click", () => {
      if (state.paused) return;
      resetRun();
      lastTs = performance.now();
      accumulator = 0;
      if (!rafId) rafId = requestAnimationFrame(loop);
    });

    window.GameWarsSDK.onLifecycle((evt) => {
      if (evt.state === "pause") {
        state.paused = true;
        clearInputs();
        if (rafId) {
          cancelAnimationFrame(rafId);
          rafId = 0;
        }
      } else if (evt.state === "resume" && state.paused) {
        state.paused = false;
        lastTs = performance.now();
        accumulator = 0;
        if (!state.outcome && !rafId) rafId = requestAnimationFrame(loop);
      }
    });

    if (!state.paused && !rafId) {
      rafId = requestAnimationFrame(loop);
    } else if (state.paused) {
      // 初始化期间收到暂停：只绘制承诺的首帧，不启动后台动画循环。
      draw();
      ready = true;
      window.GameWarsSDK.ready({ sliceId: preset.sliceId, mode: launch.mode });
    }
  } catch (err) {
    toast(`启动失败：${err.message || err}`);
    window.GameWarsSDK?.reportBootError(err);
  }
})();
