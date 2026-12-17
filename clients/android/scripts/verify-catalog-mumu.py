"""MuMu 真实 Compose/JNI/WebView 目录回归；仅操作独立 catalogfixture 包。"""
import argparse
import json
import re
import subprocess
import time
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path

PACKAGE = "com.yamiyu.gamewars.catalogfixture"
ACTIVITY = f"{PACKAGE}/com.yamiyu.gamewars.ui.MainActivity"
ORIGINAL = "com.yamiyu.gamewars"


class Device:
    def __init__(self, adb, serial, output):
        self.adb = [adb, "-s", serial]
        self.output = output
        self.output.mkdir(parents=True, exist_ok=True)
        self.receipts = []

    def run(self, *args, binary=False):
        result = subprocess.run(self.adb + list(args), capture_output=True, check=True, timeout=60)
        return result.stdout if binary else result.stdout.decode("utf-8").strip()

    def hierarchy(self):
        raw = self.run("exec-out", "uiautomator", "dump", "/dev/tty")
        start = raw.find("<?xml")
        if start < 0:
            raise RuntimeError(raw)
        xml = raw[start:raw.rfind("</hierarchy>") + len("</hierarchy>")]
        return xml, ET.fromstring(xml)

    def wait_text(self, text, timeout=40):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            xml, tree = self.hierarchy()
            if any(text in node.get("text", "") for node in tree.iter("node")):
                return xml, tree
            time.sleep(0.3)
        raise AssertionError(f"UI text not found: {text}; last UI: {xml[:6000]}")

    def tap(self, text, index=0, contains=False):
        _, tree = self.hierarchy()
        nodes = [node for node in tree.iter("node")
                 if (text in node.get("text", "") if contains else text == node.get("text", ""))]
        assert len(nodes) > index, f"Missing clickable label {text}: {ET.tostring(tree, encoding='unicode')}"
        node = nodes[index]
        assert node.get("enabled") == "true", f"Disabled: {text}"
        x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
        self.run("shell", "input", "tap", str((x1 + x2) // 2), str((y1 + y2) // 2))

    def capture(self, name):
        xml, _ = self.hierarchy()
        (self.output / f"{name}.xml").write_text(xml, encoding="utf-8")
        (self.output / f"{name}.png").write_bytes(self.run("exec-out", "screencap", "-p", binary=True))
        self.receipts.append(name)
        print(f"PASS {name}", flush=True)

    def samples(self, enabled):
        self.run("shell", f"run-as {PACKAGE} sh -c 'mkdir -p files; echo {str(enabled).lower()} > files/catalog-fixture-samples'")

    def restart(self):
        self.run("shell", "am", "force-stop", PACKAGE)
        self.run("shell", "am", "start", "-W", "-n", ACTIVITY)

    def original_saves(self):
        return self.run("shell", f"run-as {ORIGINAL} sh -c 'find files/gamewars_core -type f -path \"*/saves/*\" -exec sha256sum {{}} \\;'")

    def play_and_return(self, label, name, index=0):
        self.tap(label, index=index)
        self.wait_text("返回流")
        # 不以胶囊出现冒充游戏首帧；必须看到实际 WebView 游戏 HUD。
        self.wait_text("读档")
        self.capture(name + "-playing")
        self.tap("返回流", contains=True)
        self.wait_text("首页" if "clear" not in name else "退出清屏")
        self.capture(name + "-returned")


def verify(device, mode_file, remaining=False):
    def mode(value):
        mode_file.write_text(value, encoding="utf-8")

    def refresh(value, expected):
        mode(value)
        device.tap("游廊")
        device.wait_text("↻ 同步云端最新爽点游戏流")
        device.tap("↻ 同步云端最新爽点游戏流")
        device.wait_text("↻ 同步云端最新爽点游戏流")
        device.wait_text(expected)
        device.tap("首页")
        device.wait_text(expected)

    before = device.original_saves()
    (device.output / "original-saves-before.txt").write_text(before, encoding="utf-8")
    completed = False
    try:
        if not remaining:
            device.samples(True)
            mode("empty")
            device.restart()
            device.wait_text("云端目录暂无游戏，可玩 2 款内置样例")
            device.capture("01-empty-with-samples")
            device.tap("清屏")
            device.play_and_return("▶ 秒玩", "02-clear-sample")
            device.tap("退出清屏")
            refresh("empty", "可玩 2 款内置样例")
            device.capture("03-empty-refresh")
            device.restart()
            device.wait_text("可玩 2 款内置样例")
            device.capture("04-empty-restart")
            refresh("normal", "已同步 1 款云端游戏")
            device.capture("05-normal-three-games")
            device.play_and_return("秒玩 · 二阶段狂暴机械龙 · 雷鸣双刀斩", "06-remote")
        refresh("error", "目录请求失败")
        device.capture("08-http-error-retained")
        refresh("timeout", "目录请求失败")
        device.capture("09-read-timeout-retained")
        refresh("malformed", "目录请求失败")
        device.capture("10-malformed-retained")
        refresh("empty", "可玩 2 款内置样例")
        device.capture("11-remote-removed-samples-retained")

        # 同一测试包关掉样例导入，不删除已有块、偏好或存档。
        device.samples(False)
        mode("empty")
        device.restart()
        device.wait_text("当前没有可玩项")
        xml, tree = device.hierarchy()
        assert not any("秒玩" in node.get("text", "") for node in tree.iter("node")), xml
        device.capture("12-truly-empty-no-play")
        device.run("shell", "input", "keyevent", "66")
        device.wait_text("当前没有可玩项")
        device.capture("13-empty-keyboard-feedback")
        device.tap("刷新目录")
        device.wait_text("刷新目录")
        device.wait_text("当前没有可玩项")
        device.restart()
        device.wait_text("当前没有可玩项")
        device.capture("14-truly-empty-refresh-restart")

        mode("normal")
        device.tap("刷新目录")
        device.wait_text("已同步 1 款云端游戏")
        device.play_and_return("秒玩 · 二阶段狂暴机械龙 · 雷鸣双刀斩", "15-normal-no-samples")
        device.restart()
        device.wait_text("已同步 1 款云端游戏")
        device.capture("16-normal-restart")
        refresh("empty", "当前没有可玩项")
        device.capture("17-normal-to-empty-clears-video")
        mode("error")
        device.tap("刷新目录")
        device.wait_text("目录请求失败")
        device.capture("18-error-empty-reason")
        mode("unlisted")
        device.tap("刷新目录")
        device.wait_text("已同步 1 款云端游戏")
        device.tap("秒玩 · 二阶段狂暴机械龙 · 雷鸣双刀斩")
        device.wait_text("该游戏已下线或被撤销")
        device.capture("19-explicit-unlisted")
        mode("empty")
        device.tap("刷新目录")
        device.wait_text("当前没有可玩项")
        device.capture("20-unlisted-not-restored")
        device.samples(True)
        device.restart()
        device.wait_text("可玩 2 款内置样例")
        device.capture("21-final-guest-samples")
        completed = True
    finally:
        after = device.original_saves()
        (device.output / "original-saves-after.txt").write_text(after, encoding="utf-8")
        assert after == before, "Original guest saves changed"
        stats = json.load(urllib.request.urlopen("http://127.0.0.1:18765/fixture-stats"))
        assert stats["rejectedWrites"] == 0, stats
        report = {"completed": completed, "remainingOnly": remaining, "screens": device.receipts,
                  "originalSavesUnchanged": True, "fixtureRequests": stats}
        (device.output / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--adb", required=True)
    parser.add_argument("--serial", default="127.0.0.1:16384")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--mode-file", type=Path, required=True)
    parser.add_argument("--inspect", action="store_true")
    parser.add_argument("--remaining", action="store_true", help="从已有正常目录首页续跑错误/空态阶段")
    args = parser.parse_args()
    device = Device(args.adb, args.serial, args.output)
    if args.inspect:
        print(device.hierarchy()[0])
    else:
        verify(device, args.mode_file, args.remaining)
