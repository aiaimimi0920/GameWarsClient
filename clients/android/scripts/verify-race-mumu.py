"""MuMu 赛车回归：真实触控和截图识别，不注入或读取 WebView 内部状态。"""
import argparse
import hashlib
import io
import json
import re
import runpy
import time
import urllib.request
from pathlib import Path

from PIL import Image

Device = runpy.run_path(str(Path(__file__).with_name("verify-catalog-mumu.py")))["Device"]
PACKAGE = "com.yamiyu.gamewars.catalogfixture"


def centers(tree):
    result = {}
    for node in tree.iter("node"):
        label = node.get("text", "")
        if label:
            x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
            result[label] = ((x1 + x2) // 2, (y1 + y2) // 2)
    return result


def snapshot(device, timeout=45):
    deadline = time.monotonic() + timeout
    while True:
        xml, tree = device.hierarchy()
        fields = {node.get("resource-id"): node.get("text", "") for node in tree.iter("node")}
        outcome = fields.get("race-result-title")
        points = re.fullmatch(r"本局 (\d+) 分", fields.get("race-score", ""))
        if outcome in ("车辆损毁", "挑战超时", "冲线成功") and points:
            return {"outcome": outcome, "score": int(points.group(1)),
                    "summary": fields["race-result-summary"], "progress": fields["race-progress"],
                    "condition": fields["race-condition"]}
        if time.monotonic() >= deadline:
            (device.output / "missing-result.xml").write_text(xml, encoding="utf-8")
            (device.output / "missing-result.png").write_bytes(device.run("exec-out", "screencap", "-p", binary=True))
            labels = [node.get("text") for node in tree.iter("node") if node.get("text")]
            raise AssertionError(f"未在 {timeout}s 内取得完整赛车结算 UI：{labels}")
        time.sleep(0.5)


def hold(device, point, duration):
    x, y = point
    device.run("shell", "input", "swipe", str(x), str(y), str(x), str(y), str(duration))


def visual_drive(device, buttons, seconds=34):
    # 只识别已渲染的车身颜色，按可见来车避让；不修改装备、血量、计时或随机种子。
    colors = {(192, 132, 252): "player", (251, 113, 133): "pink",
              (56, 189, 248): "blue", (250, 204, 21): "yellow"}
    deadline = time.monotonic() + seconds
    inputs = 0
    while time.monotonic() < deadline:
        image = Image.open(io.BytesIO(device.run("exec-out", "screencap", "-p", binary=True))).convert("RGB")
        assert image.size == (1080, 1920), "视觉驾驶夹具仅校准了 1080×1920 手机布局"
        pixels = image.load()
        found = {name: [] for name in colors.values()}
        for y in range(1080, 1660, 8):
            for x in range(100, 980, 4):
                name = colors.get(pixels[x, y])
                if name and (name != "player" or y >= 1470):
                    found[name].append((x, y))
        if not found["player"]:
            continue
        position = sum(x for x, _ in found["player"]) / len(found["player"])
        rivals = [(sum(x for x, _ in points) / len(points), sum(y for _, y in points) / len(points))
                  for name, points in found.items() if name != "player" and points]
        def cost(candidate):
            return abs(candidate - position) + abs(candidate - 540) * 0.1 + sum(
                max(0, 140 - abs(candidate - x)) * max(0, (y - 1050) / 500) * 8
                for x, y in rivals)
        target = min((360, 450, 540, 630, 720), key=cost)
        if abs(target - position) > 24:
            label = "右漂移 ▶" if target > position else "◀ 左漂移"
            hold(device, buttons[label], max(40, min(130, round(abs(target - position) / 0.712))))
            inputs += 1
    return inputs


def verify(device):
    before = device.original_saves()
    (device.output / "original-saves-before.txt").write_bytes(before.replace("\r\n", "\n").encode("utf-8"))
    completed = False
    results = {}
    try:
        device.samples(True)
        device.restart()
        device.wait_text("可玩 2 款内置样例")
        root = Path(__file__).resolve().parents[3]
        results["assets"] = {}
        for name in ("game.js", "game.css", "index.html"):
            expected = hashlib.sha256((root / "samples/neon-drift-circuit" / name).read_bytes()).hexdigest()
            installed = device.run("shell", "run-as", PACKAGE, "sha256sum",
                                   f"files/bundled_samples/neon-drift-circuit/{name}").split()[0]
            assert installed == expected, f"已安装资源不是当前源码：{name}"
            results["assets"][name] = installed
        device.tap("主页")
        device.wait_text("存档隔离分仓：guest")
        device.capture("01-guest")
        device.tap("发现")
        device.wait_text("夜港疾风：极限追击")
        device.tap("▶ 秒玩爽点", index=1)
        # 等真实结算字段，不把静态 HTML 占位或尚未同步的无障碍树当作结果。
        results["idle"] = snapshot(device)
        assert results["idle"]["outcome"] is not None
        assert results["idle"]["score"] == 0, "无人操作仍自动得分"
        device.capture("02-idle-result")
        buttons = centers(device.hierarchy()[1])
        device.tap("再来一局")
        hold(device, buttons["右漂移 ▶"], 5000)
        time.sleep(2)
        results["wall"] = snapshot(device)
        assert results["wall"]["outcome"] == "车辆损毁"
        device.capture("03-wall-failure")
        time.sleep(2)
        assert snapshot(device) == results["wall"], "结算后结果继续变化"
        device.capture("04-frozen-result")

        attempts = []
        for attempt in range(1, 4):
            device.tap("再来一局")
            inputs = visual_drive(device, buttons)
            result = snapshot(device)
            attempts.append({**result, "touchInputs": inputs})
            device.capture(f"05-drive-{attempt}")
            if result["outcome"] == "冲线成功":
                break
        results["drivingAttempts"] = attempts
        assert attempts[-1]["outcome"] == "冲线成功", "三次有界视觉驾驶未完成冲线"
        device.tap("再来一局")
        time.sleep(1)
        (device.output / "06-restarted.png").write_bytes(device.run("exec-out", "screencap", "-p", binary=True))
        x, y = next(point for label, point in buttons.items() if "返回流" in label)
        device.run("shell", "input", "tap", str(x), str(y))
        device.wait_text("首页")
        device.capture("07-returned")
        completed = True
    except Exception as error:
        results["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        after = device.original_saves()
        (device.output / "original-saves-after.txt").write_bytes(after.replace("\r\n", "\n").encode("utf-8"))
        assert after == before, "原应用存档发生变化"
        stats = json.load(urllib.request.urlopen("http://127.0.0.1:18765/fixture-stats", timeout=5))
        assert stats["rejectedWrites"] == 0
        results.update(completed=completed, originalSavesUnchanged=True,
                       fixtureRequests=stats, screens=device.receipts)
        (device.output / "result.json").write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--adb", required=True)
    parser.add_argument("--serial", default="127.0.0.1:16384")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    verify(Device(args.adb, args.serial, args.output))
