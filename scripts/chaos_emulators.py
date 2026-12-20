#!/usr/bin/env python3
"""Android emulator chaos harness for nokcam (Block G5).

Runs repeated process-kill, Doze, battery-threshold, and rapid-restart rounds
against Android emulators only (refuses physical serials unless explicitly allowed).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time

ADB = os.environ.get("NOKCAM_ADB", r"D:/AI/tools/platform-tools/adb.exe")
PKG = "com.nokcam.app.dev"


def adb(serial: str, *args: str, check: bool = True) -> str:
    res = subprocess.run(
        [ADB, "-s", serial, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )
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
        if "FATAL EXCEPTION" not in line:
            continue
        # Shell utility crashes (e.g. `svc` lacking CHANGE_WIFI_STATE on API 24) are not app crashes.
        if "com.android.commands.svc" in line or "IN SYSTEM PROCESS" in line and "com.nokcam" not in line:
            continue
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


def scenario_power_doze(serial: str) -> None:
    """Sleep at 18%, plug into Doze at 20% and 34% (must stay asleep), wake at 35% inside Doze."""
    try:
        adb(serial, "emu", "power", "ac", "off", check=False)
        adb(serial, "emu", "power", "capacity", "18", check=False)
        time.sleep(18)
        if read_low_battery_sleep(serial) is not True:
            raise AssertionError("expected low_battery_sleep=true at 18%")
        adb(serial, "shell", "dumpsys", "deviceidle", "force-idle", check=False)
        adb(serial, "emu", "power", "ac", "on", check=False)
        adb(serial, "emu", "power", "capacity", "20", check=False)
        time.sleep(18)
        if read_low_battery_sleep(serial) is not True:
            raise AssertionError("expected to stay asleep at 20% even on charger")
        adb(serial, "emu", "power", "capacity", "34", check=False)
        time.sleep(18)
        if read_low_battery_sleep(serial) is not True:
            raise AssertionError("expected to stay asleep at 34%")
        adb(serial, "emu", "power", "capacity", "35", check=False)
        time.sleep(18)
        if read_low_battery_sleep(serial) is not False:
            raise AssertionError("expected wake at 35% inside Doze")
        if not is_service_running(serial):
            raise AssertionError("GuardService not foreground after waking inside Doze")
    finally:
        adb(serial, "shell", "dumpsys", "deviceidle", "unforce", check=False)
        adb(serial, "emu", "power", "capacity", "80", check=False)
        adb(serial, "emu", "power", "ac", "on", check=False)


def read_registry_summary(serial: str) -> dict:
    raw = subprocess.run(
        [ADB, "-s", serial, "exec-out", "run-as", PKG, "cat", "files/events/runtime_state.json"],
        capture_output=True, timeout=15,
    ).stdout
    data = json.loads(raw.decode("utf-8"))
    devs = data.get("devices", {})
    return {"epoch": devs.get("current_epoch"), "role": devs.get("local_role")}


def scenario_rejoin(serial: str) -> None:
    """Daily-driver absence: drop Wi-Fi for 90 s, return, and keep following the reachable senior hub."""
    before = read_registry_summary(serial)
    # API 24 shell lacks CHANGE_WIFI_STATE for `svc wifi`; userdebug emulators allow adb root.
    adb(serial, "root", check=False)
    time.sleep(2)
    try:
        adb(serial, "shell", "svc", "wifi", "disable", check=False)
        time.sleep(90)
    finally:
        adb(serial, "shell", "svc", "wifi", "enable", check=False)
    launch_app(serial)
    time.sleep(15)
    after = read_registry_summary(serial)
    if not is_service_running(serial):
        raise AssertionError("GuardService not running after Wi-Fi rejoin")
    if after["epoch"] is None or after["epoch"] < before["epoch"]:
        raise AssertionError(f"epoch regressed across Wi-Fi rejoin: {before} -> {after}")
    if after["epoch"] > before["epoch"] + 2:
        raise AssertionError(f"epoch storm across Wi-Fi rejoin: {before} -> {after}")


SCENARIOS = {
    "kill": scenario_process_kill,
    "doze": scenario_doze,
    "battery": scenario_battery_cycle,
    "restart": scenario_rapid_restart,
    "power_doze": scenario_power_doze,
    "rejoin": scenario_rejoin,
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
