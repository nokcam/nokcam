#!/usr/bin/env python3
"""Connect to Android 11+ wireless debugging with automatic mDNS port discovery.

On MIUI / HyperOS, the wireless debugging port changes every time adbd restarts,
and adbd itself sleeps when the screen turns off. The script finds the current `_adb-tls-connect._tcp`
port via `adb mdns services` and enables keep-awake while plugged into USB.

Examples:
  python scripts/connect-wireless.py --ip 192.168.137.185
  python scripts/connect-wireless.py --serial ecc9ecb1
"""

import argparse
import re
import subprocess
import sys


def adb(adb_path: str, *args: str, timeout: int = 15) -> str:
    proc = subprocess.run(
        [adb_path, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
        check=False,
    )
    return (proc.stdout + "\n" + proc.stderr).strip()


def find_mdns_endpoints(adb_path: str, ip: str | None, serial: str | None) -> list[str]:
    output = adb(adb_path, "mdns", "services", timeout=10)
    endpoints: list[str] = []
    for line in output.splitlines():
        if "_adb-tls-connect._tcp" not in line:
            continue
        if serial:
            # Service name starts with adb-<serial>- (e.g. adb-ecc9ecb1-XXXX._adb-tls-connect._tcp)
            if not re.search(rf"\badb-{re.escape(serial)}-", line):
                continue
        elif ip and f"{ip}:" not in line:
            continue
        match = re.search(r"\b(?:\d{1,3}\.){3}\d{1,3}:\d+\b", line)
        if match and match.group(0) not in endpoints:
            endpoints.append(match.group(0))
    return endpoints


def connect_first_alive(adb_path: str, endpoints: list[str]) -> str | None:
    for endpoint in endpoints:
        state = adb(adb_path, "-s", endpoint, "get-state", timeout=5)
        if state.strip() == "device":
            return endpoint
        # Drop stale/offline mDNS cache entries (HyperOS keeps the previous port in mDNS).
        adb(adb_path, "disconnect", endpoint, timeout=5)
        out = adb(adb_path, "connect", endpoint, timeout=8)
        if "connected to" not in out:
            continue
        if adb(adb_path, "-s", endpoint, "get-state", timeout=5).strip() == "device":
            return endpoint
        adb(adb_path, "disconnect", endpoint, timeout=5)
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Auto-connect to wireless debugging via mDNS")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--ip", help="Phone IP address on the local network or hotspot")
    target.add_argument("--serial", help="Device serial number (adb ID) for mDNS discovery without knowing the IP")
    parser.add_argument("--adb", default="adb", help="Path to adb.exe")
    parser.add_argument("--no-keep-awake", action="store_true", help="Do not change screen keep-awake settings")
    args = parser.parse_args()

    endpoints = find_mdns_endpoints(args.adb, args.ip, args.serial)
    target_desc = args.ip or args.serial
    if not endpoints:
        print(
            f"_adb-tls-connect port for {target_desc} not found via mDNS. "
            "Unlock the phone screen once and re-run the command.",
            file=sys.stderr,
        )
        return 1

    serial = connect_first_alive(args.adb, endpoints)
    if not serial:
        print(f"None of the mDNS endpoints for {target_desc} accepted an ADB connection.", file=sys.stderr)
        return 1
    print(f"Connected: {serial}")
    # Wake the screen and dismiss the unsecured keyguard after connecting.
    adb(args.adb, "-s", serial, "shell", "input", "keyevent", "224")
    adb(args.adb, "-s", serial, "shell", "wm", "dismiss-keyguard")

    if not args.no_keep_awake:
        # Prevent MIUI/HyperOS from sleeping debugging while plugged in, and keep the screen on longer.
        adb(args.adb, "-s", serial, "shell", "settings", "put", "global", "stay_on_while_plugged_in", "3")
        adb(args.adb, "-s", serial, "shell", "settings", "put", "system", "screen_off_timeout", "600000")
        adb(args.adb, "-s", serial, "shell", "settings", "put", "global", "wifi_sleep_policy", "2")
        adb(args.adb, "-s", serial, "shell", "svc", "power", "stayon", "true")

    print(f"Done: {serial}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
