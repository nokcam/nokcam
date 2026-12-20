#!/usr/bin/env python3
"""Android emulator chaos harness for nokcam (Block G5).

Runs repeated process-kill, Doze, battery-threshold, and rapid-restart rounds
against Android emulators only (refuses physical serials unless explicitly allowed).
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import time

ADB = os.environ.get("NOKCAM_ADB", r"D:/AI/tools/platform-tools/adb.exe")
PKG = "com.nokcam.app.dev"


def adb(serial: str, *args: str, check: bool = True) -> str:
    res = subprocess.run([ADB, "-s", serial, *args], capture_output=True, text=True, timeout=30)
    if check and res.returncode != 0:
        raise RuntimeError(f"adb {serial} {' '.join(args)} failed: {res.stderr.strip()}")
    return res.stdout


def is_service_running(serial: str) -> bool:
    out = adb(serial, "shell", "dumpsys", "activity", "services", PKG)
    return f"{PKG}/com.nokcam.app.GuardService" in out and "isForeground=true" in out


def launch_app(serial: str) -> None:
    adb(serial, "shell", "monkey", "-p", PKG, "-c", "android.intent.category.LAUNCHER", "1")
    time.sleep(4)


def read_low_battery_sleep(serial: str) -> bool | None:
    xml = adb(serial, "shell", "run-as", PKG, "cat", "shared_prefs/nokcam_power.xml", check=False)
    m = re.search(r'name="low_battery_sleep" value="(true|false)"', xml)
    return (m.group(1) == "true") if m else None


def has_fatal_crash(serial: str) -> str | None:
    logs = adb(serial, "logcat", "-d", check=False)
    for line in logs.splitlines():
        if "FATAL EXCEPTION" in line or f"ANR in {PKG}" in line:
            return line
    return None


def scenario_process_kill(serial: str) -> None:
    pid = adb(serial, "shell", "pidof", PKG).strip()
    if pid:
        adb(serial, "shell", "kill", "-9", pid, check=False)
    else:
        adb(serial, "shell", "am", "force-stop", PKG)
    time.sleep(3)
    launch_app(serial)
    if not is_service_running(serial):
        raise AssertionError("GuardService did not return after process kill")


def scenario_doze(serial: str) -> None:
    adb(serial, "shell", "dumpsys", "deviceidle", "force-idle", check=False)
    time.sleep(8)
    adb(serial, "shell", "dumpsys", "deviceidle", "unforce", check=False)
    launch_app(serial)
    if not is_service_running(serial):
        raise AssertionError("GuardService lost after Doze cycle")


def scenario_battery_cycle(serial: str) -> None:
    try:
        adb(serial, "emu", "power", "ac", "off")
        adb(serial, "emu", "power", "capacity", "20")
        time.sleep(18)
        if read_low_battery_sleep(serial) is not True:
            raise AssertionError("expected low_battery_sleep=true at 20%")
        adb(serial, "emu", "power", "capacity", "30")
        time.sleep(18)
        if read_low_battery_sleep(serial) is not True:
            raise AssertionError("expected to stay asleep at 30%")
        adb(serial, "emu", "power", "capacity", "35")
        time.sleep(18)
        if read_low_battery_sleep(serial) is not False:
            raise AssertionError("expected wake at 35%")
    finally:
        adb(serial, "emu", "power", "capacity", "80", check=False)
        adb(serial, "emu", "power", "ac", "on", check=False)


def scenario_rapid_restart(serial: str) -> None:
    for _ in range(4):
        adb(serial, "shell", "am", "force-stop", PKG)
        time.sleep(1)
        adb(serial, "shell", "monkey", "-p", PKG, "-c", "android.intent.category.LAUNCHER", "1")
        time.sleep(2)
    time.sleep(3)
    if not is_service_running(serial):
        raise AssertionError("GuardService not running after rapid restarts")


SCENARIOS = {
    "kill": scenario_process_kill,
    "doze": scenario_doze,
    "battery": scenario_battery_cycle,
    "restart": scenario_rapid_restart,
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--serials", default="emulator-5556,emulator-5558")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--scenarios", default="kill,doze,battery,restart")
    parser.add_argument("--allow-physical", action="store_true")
    args = parser.parse_args()

    serials = [s.strip() for s in args.serials.split(",") if s.strip()]
    for s in serials:
        if not s.startswith("emulator-") and not args.allow_physical:
            print(f"REFUSED: {s} is not an emulator (pass --allow-physical explicitly)")
            return 2

    failures = 0
    for s in serials:
        if not is_service_running(s):
            print(
                f"REFUSED: GuardService is not running on {s}. "
                "Pair and arm the emulator first (see scripts/lab-auto-pair.py and /hub/camera/guard).",
                flush=True,
            )
            return 2
        adb(s, "logcat", "-c", check=False)
        for rnd in range(1, args.rounds + 1):
            for name in args.scenarios.split(","):
                fn = SCENARIOS[name.strip()]
                t0 = time.monotonic()
                try:
                    fn(s)
                    crash = has_fatal_crash(s)
                    if crash:
                        raise AssertionError(f"crash in logcat: {crash}")
                    print(f"PASS {s} round={rnd} {name} ({time.monotonic() - t0:.1f}s)", flush=True)
                except Exception as exc:
                    failures += 1
                    print(f"FAIL {s} round={rnd} {name}: {exc}", flush=True)
    print(f"Done: {failures} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
