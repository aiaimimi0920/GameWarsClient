(async function () {
  "use strict";

  const toastEl = document.getElementById("hud-toast");
  let toastTimer = 0;
  function showToast(msg) {
    if (!toastEl) return;
    toastEl.textContent = msg;
    toastEl.classList.add("visible");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("visible"), 2400);
  }

  try {
    const canvas = document.getElementById("stage");
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) throw new Error("CANVAS_2D_UNAVAILABLE");

    const modeEl = document.getElementById("hud-mode");
    const sceneEl = document.getElementById("hud-scene");
    const loadoutEl = document.getElementById("hud-loadout");
    const scoreEl = document.getElementById("hud-score");

    async function loadJson(relPath) {
      const clean = String(relPath || "").replace(/^\.?\//, "");
      if (!clean || clean.includes("..")) throw new Error(`INVALID_ASSET_PATH:${relPath}`);
      const res = await fetch(`./${clean}`);
      if (!res.ok) throw new Error(`LOAD_FAILED:${clean}:${res.status}`);
      return res.json();
    }

    const launch = await window.GameWarsSDK.getLaunchContext();
    let preset;
    if (launch.mode === "full") {
      preset = {
        sliceId: "full-campaign",
        chunkPath: "chunks/arena_dragon.json",
        weapon: "starter-blade",
        weaponLabel: "制式轻型短刃（第 1 章起点）",
        dashCooldownMs: 900,
        attackDamage: 16,
        droneCount: 0,
        timeSlowFactor: 1,
        bossHp: 1200,
        bossPhase: 1,
        loadoutTags: ["完整战役 · 第 1 章哨站", "制式短刃"],
      };
    } else {
      const targetPresetPath =
        launch.presetPath ||
        (launch.sliceId === "siege-overdrive"
          ? "slices/siege-overdrive.preset.json"
          : "slices/boss-dual-thunder.preset.json");
      preset = launch.preset || (await loadJson(targetPresetPath));
    }

    if (!preset || typeof preset.chunkPath !== "string" || typeof preset.bossHp !== "number") {
      throw new Error("INVALID_PRESET_SCHEMA");
    }
    const arena = await loadJson(preset.chunkPath);

    modeEl.textContent = launch.mode === "full" ? "完整战役" : "爽点直达";
    sceneEl.textContent = arena.name;
    loadoutEl.replaceChildren();
    for (const tag of launch.loadoutTags?.length ? launch.loadoutTags : preset.loadoutTags || []) {
      const span = document.createElement("span");
      span.textContent = tag;
      loadoutEl.append(span);
    }

    const state = {
      paused: false,
      score: Number(launch.initialSave?.score || 0),
      combo: 0,
      timeSlowRemainingSec: 0,
      dashCooldownRemainingSec: 0,
      boltSpawnAcc: 0,
      player: { x: 260, y: 480, vx: 0, vy: 0, facing: 1, grounded: false, slashTimerSec: 0 },
      boss: {
        x: 930,
        y: 330,
        hp: preset.bossHp,
        maxHp: preset.bossHp,
        phase: preset.bossPhase || 1,
        t: 0,
      },
      bolts: [],
      sparks: [],
      swarm: Array.from({ length: preset.droneCount ? 7 : 3 }, (_, idx) => ({
        angle: idx * 0.9,
        radius: 110 + (idx % 3) * 38,
      })),
    };

    // 仅已确认的云端空档免回读；原生本地未命中或旧宿主仍需后台恢复。
    if (launch.initialSave == null && launch.initialSaveSlot !== "progress") {
      window.GameWarsSDK.load("progress")
        .then((ack) => {
          if (ack?.data && typeof ack.data.score === "number" && state.score === 0) {
            state.score = ack.data.score;
            updateScoreLabel();
          }
        })
        .catch(() => {});
    }

    function updateScoreLabel() {
      scoreEl.textContent = `第 ${state.boss.phase} 波 · 战绩 ${state.score} · 连击 x${state.combo}`;
    }
    updateScoreLabel();

    function finishBossPhase() {
      if (state.boss.hp > 0) return false;
      state.score += 1500;
      state.boss.hp = state.boss.maxHp;
      state.boss.phase += 1;
      // 旧波双方子弹一并退场，不能继续攻击或跨波重复结算。
      state.bolts.length = 0;
      state.boltSpawnAcc = 0;
      showToast(`击破阶段！进入第 ${state.boss.phase} 波狂暴轮次`);
      return true;
    }

    const keys = { left: false, right: false };
    function clearInputs() {
      keys.left = false;
      keys.right = false;
    }

    function triggerJump() {
      if (state.paused) return;
      if (state.player.grounded || preset.weapon === "dual-thunder") {
        state.player.vy = -750;
        state.player.grounded = false;
      }
    }

    function spawnSparks(x, y, color, count) {
      for (let i = 0; i < count; i++) {
        const a = Math.random() * Math.PI * 2;
        const spd = 120 + Math.random() * 420;
        state.sparks.push({
          x,
          y,
          vx: Math.cos(a) * spd,
          vy: Math.sin(a) * spd,
          lifeSec: 0.36 + Math.random() * 0.24,
          color,
        });
      }
    }

    function triggerDash() {
      if (state.paused || state.dashCooldownRemainingSec > 0) return;
      state.dashCooldownRemainingSec = (preset.dashCooldownMs || 600) / 1000;
      if (preset.timeSlowFactor < 1) {
        state.timeSlowRemainingSec = 2.6;
        spawnSparks(state.player.x, state.player.y, "#fde047", 18);
        showToast("时间缓速力场已展开！");
      } else {
        state.player.x = Math.max(80, Math.min(1180, state.player.x + state.player.facing * 190));
        state.player.vy = -120;
        spawnSparks(state.player.x, state.player.y, "#38bdf8", 20);
      }
    }

    function triggerSlash() {
      if (state.paused) return;
      state.player.slashTimerSec = 0.23;
      const reach = preset.weapon === "dual-thunder" ? 260 : 170;
      const dx = state.boss.x - state.player.x;
      const dy = state.boss.y - state.player.y;
      if (preset.droneCount > 0) {
        for (let i = 0; i < preset.droneCount; i++) {
          state.bolts.push({
            x: state.player.x + (i - 1.5) * 24,
            y: state.player.y - 46,
            vx: 900,
            vy: (state.boss.y - state.player.y) * 1.8 + (i - 1.5) * 42,
            friendly: true,
            color: "#fbbf24",
          });
        }
      }
      if (Math.hypot(dx, dy) <= reach + 95) {
        state.boss.hp = Math.max(0, state.boss.hp - preset.attackDamage);
        state.combo += 1;
        state.score += preset.attackDamage * (1 + Math.min(5, Math.floor(state.combo / 4)));
        spawnSparks(
          state.boss.x - 40,
          state.boss.y,
          preset.weapon === "dual-thunder" ? "#7dd3fc" : "#f97316",
          24,
        );
        finishBossPhase();
        updateScoreLabel();
      }
    }

    window.addEventListener("keydown", (e) => {
      if (e.code === "ArrowLeft" || e.code === "KeyA") keys.left = true;
      if (e.code === "ArrowRight" || e.code === "KeyD") keys.right = true;
      if (e.code === "ArrowUp" || e.code === "KeyW" || e.code === "Space") triggerJump();
      if (e.code === "KeyJ" || e.code === "KeyZ") triggerSlash();
      if (e.code === "KeyK" || e.code === "ShiftLeft") triggerDash();
    });
    window.addEventListener("keyup", (e) => {
      if (e.code === "ArrowLeft" || e.code === "KeyA") keys.left = false;
      if (e.code === "ArrowRight" || e.code === "KeyD") keys.right = false;
    });
    window.addEventListener("blur", clearInputs);

    function bindHold(id, field) {
      const btn = document.getElementById(id);
      btn.addEventListener("pointerdown", () => {
        if (!state.paused) keys[field] = true;
      });
      const clear = () => {
        keys[field] = false;
      };
      btn.addEventListener("pointerup", clear);
      btn.addEventListener("pointercancel", clear);
      btn.addEventListener("pointerleave", clear);
    }
    bindHold("btn-left", "left");
    bindHold("btn-right", "right");
    document.getElementById("btn-jump").addEventListener("pointerdown", triggerJump);
    document.getElementById("btn-slash").addEventListener("pointerdown", triggerSlash);
    document.getElementById("btn-dash").addEventListener("pointerdown", triggerDash);
    canvas.addEventListener("pointerdown", (e) => {
      const rect = canvas.getBoundingClientRect();
      const clickX = ((e.clientX - rect.left) / rect.width) * 1280;
      state.player.facing = clickX >= state.player.x ? 1 : -1;
      triggerSlash();
    });

    document.getElementById("btn-save").addEventListener("click", async () => {
      try {
        const ack = await window.GameWarsSDK.save("progress", {
          score: state.score,
          combo: state.combo,
          sliceId: preset.sliceId,
        });
        showToast(`进度已保存（rev ${ack.revision}）`);
      } catch (err) {
        showToast(`存档暂不可用：${err.message}`);
      }
    });

    document.getElementById("btn-load").addEventListener("click", async () => {
      try {
        const ack = await window.GameWarsSDK.load("progress");
        if (ack?.data && typeof ack.data.score === "number") {
          state.score = ack.data.score;
          state.combo = Number(ack.data.combo || 0);
          updateScoreLabel();
          showToast(`已恢复存档（rev ${ack.revision} · 战绩 ${state.score}）`);
        } else {
          showToast("当前账号暂无已存战绩");
        }
      } catch (err) {
        showToast(`读档失败：${err.message}`);
      }
    });

    // 基于固定时间步长 dt（秒）驱动物理与计时，60Hz / 120Hz ProMotion / 144Hz 速率完全一致
    function step(dt) {
      if (state.dashCooldownRemainingSec > 0) {
        state.dashCooldownRemainingSec = Math.max(0, state.dashCooldownRemainingSec - dt);
      }
      if (state.timeSlowRemainingSec > 0) {
        state.timeSlowRemainingSec = Math.max(0, state.timeSlowRemainingSec - dt);
      }
      const worldScale = state.timeSlowRemainingSec > 0 ? preset.timeSlowFactor : 1;
      const p = state.player;
      const speed = preset.weapon === "dual-thunder" ? 504 : 408;
      p.vx = (keys.right ? speed : 0) - (keys.left ? speed : 0);
      if (p.vx > 0) p.facing = 1;
      if (p.vx < 0) p.facing = -1;
      p.x = Math.max(70, Math.min(1210, p.x + p.vx * dt));
      p.vy += 2088 * dt;
      const prevY = p.y;
      p.y += p.vy * dt;
      p.grounded = false;
      for (const plat of arena.platforms) {
        if (p.x >= plat.x && p.x <= plat.x + plat.w && prevY <= plat.y && p.y >= plat.y && p.vy >= 0) {
          p.y = plat.y;
          p.vy = 0;
          p.grounded = true;
        }
      }
      if (p.y > 680) {
        p.y = 480;
        p.vy = 0;
      }
      if (p.slashTimerSec > 0) p.slashTimerSec = Math.max(0, p.slashTimerSec - dt);

      const b = state.boss;
      b.t += 1.92 * dt * worldScale;
      b.x = 900 + Math.sin(b.t) * 140;
      b.y = 300 + Math.cos(b.t * 1.4) * 85;
      for (const drone of state.swarm) {
        drone.angle += 1.5 * dt * worldScale;
      }

      state.boltSpawnAcc += 2.7 * dt * worldScale;
      if (state.boltSpawnAcc >= 1) {
        state.boltSpawnAcc -= 1;
        const ang = Math.atan2(p.y - 24 - b.y, p.x - b.x);
        state.bolts.push({
          x: b.x - 60,
          y: b.y,
          vx: Math.cos(ang) * 450 * worldScale,
          vy: Math.sin(ang) * 450 * worldScale,
          friendly: false,
          color: "#f43f5e",
        });
      }

      for (let i = state.bolts.length - 1; i >= 0; i--) {
        const bolt = state.bolts[i];
        bolt.x += bolt.vx * dt;
        bolt.y += bolt.vy * dt;
        if (bolt.friendly && Math.hypot(bolt.x - b.x, bolt.y - b.y) < 88) {
          b.hp = Math.max(0, b.hp - 22);
          state.score += 35;
          state.combo += 1;
          spawnSparks(bolt.x, bolt.y, "#fbbf24", 8);
          state.bolts.splice(i, 1);
          const phaseFinished = finishBossPhase();
          updateScoreLabel();
          if (phaseFinished) break;
          continue;
        }
        if (!bolt.friendly && Math.hypot(bolt.x - p.x, bolt.y - (p.y - 24)) < 28) {
          state.combo = 0;
          spawnSparks(p.x, p.y - 24, "#fb7185", 12);
          state.bolts.splice(i, 1);
          updateScoreLabel();
          continue;
        }
        if (bolt.x < -40 || bolt.x > 1320 || bolt.y < -40 || bolt.y > 760) {
          state.bolts.splice(i, 1);
        }
      }

      for (let i = state.sparks.length - 1; i >= 0; i--) {
        const sp = state.sparks[i];
        sp.x += sp.vx * dt;
        sp.y += sp.vy * dt;
        sp.lifeSec -= dt;
        if (sp.lifeSec <= 0) state.sparks.splice(i, 1);
      }
    }

    function draw() {
      const grad = ctx.createLinearGradient(0, 0, 0, 720);
      grad.addColorStop(0, arena.skyTop);
      grad.addColorStop(1, arena.skyBottom);
      ctx.fillStyle = grad;
      ctx.fillRect(0, 0, 1280, 720);

      if (state.timeSlowRemainingSec > 0) {
        ctx.strokeStyle = "rgba(250, 204, 21, 0.35)";
        ctx.lineWidth = 6;
        ctx.beginPath();
        ctx.arc(state.player.x, state.player.y - 24, 210, 0, Math.PI * 2);
        ctx.stroke();
      }

      for (const plat of arena.platforms) {
        ctx.fillStyle = "#1e293b";
        ctx.fillRect(plat.x, plat.y, plat.w, 16);
        ctx.fillStyle = arena.accent;
        ctx.fillRect(plat.x, plat.y, plat.w, 3);
      }

      const b = state.boss;
      ctx.save();
      ctx.translate(b.x, b.y);
      ctx.fillStyle = "#334155";
      ctx.beginPath();
      ctx.moveTo(-85, 0);
      ctx.lineTo(-20, -64);
      ctx.lineTo(78, -32);
      ctx.lineTo(95, 24);
      ctx.lineTo(-30, 56);
      ctx.closePath();
      ctx.fill();
      ctx.strokeStyle = b.phase >= 2 ? "#38bdf8" : "#f59e0b";
      ctx.lineWidth = 3;
      ctx.stroke();
      ctx.fillStyle = "#ef4444";
      ctx.beginPath();
      ctx.arc(-44, -10, 14, 0, Math.PI * 2);
      ctx.fill();
      for (const drone of state.swarm) {
        const sx = Math.cos(drone.angle) * drone.radius;
        const sy = Math.sin(drone.angle) * (drone.radius * 0.48);
        ctx.fillStyle = "#fb7185";
        ctx.fillRect(sx - 8, sy - 8, 16, 16);
      }
      ctx.restore();

      ctx.fillStyle = "rgba(15, 23, 42, 0.82)";
      ctx.fillRect(360, 66, 560, 22);
      ctx.fillStyle = b.phase >= 2 ? "#38bdf8" : "#f97316";
      ctx.fillRect(363, 69, Math.max(0, (b.hp / b.maxHp) * 554), 16);
      ctx.fillStyle = "#f8fafc";
      ctx.font = "600 12px sans-serif";
      ctx.fillText(`${arena.bossName} · HP ${b.hp}/${b.maxHp}`, 372, 82);

      const p = state.player;
      ctx.fillStyle = "#e2e8f0";
      ctx.fillRect(p.x - 14, p.y - 48, 28, 48);
      ctx.fillStyle = preset.weapon === "dual-thunder" ? "#38bdf8" : "#fbbf24";
      ctx.fillRect(p.x - 16, p.y - 42, 32, 8);

      if (preset.droneCount > 0) {
        for (let i = 0; i < preset.droneCount; i++) {
          const ox = p.x + Math.cos(b.t * 1.6 + i * 1.57) * 44;
          const oy = p.y - 54 + Math.sin(b.t * 1.6 + i * 1.57) * 18;
          ctx.fillStyle = "#fbbf24";
          ctx.beginPath();
          ctx.arc(ox, oy, 6, 0, Math.PI * 2);
          ctx.fill();
        }
      }

      if (p.slashTimerSec > 0) {
        ctx.strokeStyle = preset.weapon === "dual-thunder" ? "#7dd3fc" : "#fde047";
        ctx.lineWidth = preset.weapon === "dual-thunder" ? 7 : 4;
        ctx.beginPath();
        ctx.arc(
          p.x + p.facing * 42,
          p.y - 26,
          preset.weapon === "dual-thunder" ? 115 : 70,
          -0.9,
          0.9,
        );
        ctx.stroke();
      }

      for (const bolt of state.bolts) {
        ctx.fillStyle = bolt.color;
        ctx.beginPath();
        ctx.arc(bolt.x, bolt.y, bolt.friendly ? 6 : 7, 0, Math.PI * 2);
        ctx.fill();
      }
      for (const sp of state.sparks) {
        ctx.fillStyle = sp.color;
        ctx.fillRect(sp.x, sp.y, 4, 4);
      }
    }

    const FIXED_DT = 1 / 60;
    let rafId = 0;
    let lastTs = performance.now();
    let accumulator = FIXED_DT;
    let announcedReady = false;

    function frame(now) {
      if (state.paused) {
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
      if (!announcedReady) {
        announcedReady = true;
        window.GameWarsSDK.ready({ sliceId: preset.sliceId, mode: launch.mode });
      }
      rafId = requestAnimationFrame(frame);
    }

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
        if (!rafId) rafId = requestAnimationFrame(frame);
      }
    });

    if (!state.paused && !rafId) {
      rafId = requestAnimationFrame(frame);
    } else if (state.paused) {
      // 初始化期间收到暂停：只绘制承诺的首帧，不启动后台动画循环。
      draw();
      announcedReady = true;
      window.GameWarsSDK.ready({ sliceId: preset.sliceId, mode: launch.mode });
    }
  } catch (err) {
    showToast(`启动失败：${err.message || err}`);
    window.GameWarsSDK?.reportBootError(err);
  }
})();
