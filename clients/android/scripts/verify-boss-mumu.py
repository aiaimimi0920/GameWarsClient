"""MuMu 游客击破回归；仅操作已安装的独立 catalogfixture 包，不保存游戏。"""
import argparse
import hashlib
import json
import re
import runpy
import time
import urllib.request
from pathlib import Path

Device = runpy.run_path(str(Path(__file__).with_name("verify-catalog-mumu.py")))["Device"]
PACKAGE = "com.yamiyu.gamewars.catalogfixture"


def center(device, label):
    _, tree = device.hierarchy()
    node = next(node for node in tree.iter("node") if node.get("text") == label)
    x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
    return (x1 + x2) // 2, (y1 + y2) // 2


def score(device):
    _, tree = device.hierarchy()
    for node in tree.iter("node"):
        match = re.fullmatch(r"第 (\d+) 波 · 战绩 (\d+) · 连击 x\d+", node.get("text", ""))
        if match:
            return tuple(map(int, match.groups()))
    raise AssertionError("Missing updated wave/score HUD")


def enter(device, title, phase, name):
    device.tap("选段", contains=True)
    device.tap("[爽点] " + title, contains=True)
    device.wait_text("秒玩 · " + title)
    device.tap("秒玩 · " + title, contains=True)
    device.wait_text(f"第 {phase} 波")
    device.capture(name)


def move_right(device, duration):
    x, y = center(device, "向右")
    device.run("shell", "input", "swipe", str(x), str(y), str(x), str(y), str(duration))


def attack_to_phase(device, target, name, maximum_batches=20):
    x, y = center(device, "主武器爆发")
    for _ in range(maximum_batches):
        device.run("shell", f"i=0; while [ $i -lt 16 ]; do input tap {x} {y}; i=$((i+1)); done")
        # 等在途子弹落地，再读可见 HUD；不读写 WebView 内部游戏状态。
        time.sleep(2)
        phase, points = score(device)
        if phase >= target:
            device.capture(name)
            time.sleep(2)
            settled = score(device)
            assert settled == (phase, points), "停止攻击后仍在推进或刷分"
            device.capture(name + "-settled")
            return {"phase": phase, "score": points}
    raise AssertionError(f"未在 {maximum_batches} 批真实触控内到达第 {target} 波")


def verify(device):
    original = device.original_saves()
    (device.output / "original-saves-before.txt").write_bytes(original.replace("\r\n", "\n").encode("utf-8"))
    completed = False
    results = {}
    try:
        device.samples(True)
        device.restart()
        device.wait_text("可玩 2 款内置样例")
        source = Path(__file__).resolve().parents[3] / "samples/sky-blade-bastion/game.js"
        expected = hashlib.sha256(source.read_bytes()).hexdigest()
        installed = device.run("shell", "run-as", PACKAGE, "sha256sum",
                               "files/bundled_samples/sky-blade-bastion/game.js").split()[0]
        assert installed == expected, "安装后的样例未更新，不能用旧缓存冒充回归"
        results["sampleSha256"] = installed
        device.tap("主页")
        device.wait_text("存档隔离分仓：guest")
        device.capture("01-guest")
        device.tap("首页")

        enter(device, "百机防空甲板", 1, "02-siege-start")
        # x≈500，最近 Boss x=760，纵向仍有间距，始终在 265 的近战范围外。
        move_right(device, 580)
        results["projectileWave2"] = attack_to_phase(device, 2, "03-projectile-wave2")
        results["projectileWave3"] = attack_to_phase(device, 3, "04-projectile-wave3")
        device.tap("返回流", contains=True)
        device.wait_text("首页")
        device.capture("05-siege-returned")

        enter(device, "二阶段狂暴机械龙", 2, "06-melee-start")
        move_right(device, 850)
        results["meleeWave3"] = attack_to_phase(device, 3, "07-melee-wave3")
        device.tap("返回流", contains=True)
        device.wait_text("首页")
        device.capture("08-melee-returned")
        completed = True
    finally:
        after = device.original_saves()
        (device.output / "original-saves-after.txt").write_bytes(after.replace("\r\n", "\n").encode("utf-8"))
        assert after == original, "原应用存档发生变化"
        stats = json.load(urllib.request.urlopen("http://127.0.0.1:18765/fixture-stats", timeout=5))
        assert stats["rejectedWrites"] == 0, stats
        result = {"completed": completed, "originalSavesUnchanged": True,
                  "fixtureRequests": stats, "screens": device.receipts, **results}
        (device.output / "result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--adb", required=True)
    parser.add_argument("--serial", default="127.0.0.1:16384")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    verify(Device(args.adb, args.serial, args.output))
