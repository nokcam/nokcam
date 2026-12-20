#!/usr/bin/env python3
"""Automatically pair nokcam dev devices without scanning a QR code with the camera.

Uses the debug-only /lab/pair_payload (on the hub) and /lab/pair (on the camera) endpoints
over a temporary `adb forward`. These endpoints are absent in release builds (404).

Examples:
  python scripts/lab-auto-pair.py --adb D:/AI/tools/platform-tools/adb.exe \
      --hub 7f62be53 --cam 192.168.31.102:38799

  # If the hub is on a release build (no /lab/pair_payload) — decode a QR screenshot with ZXing:
  python scripts/lab-auto-pair.py --adb D:/AI/tools/platform-tools/adb.exe \
      --qr-png tools-scratch/f5-qr.png --cam 192.168.31.102:38799
"""

import argparse
import json
import os
import socket
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def adb(adb_path: str, serial: str, *args: str) -> str:
    proc = subprocess.run(
        [adb_path, "-s", serial, *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=15,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"adb {' '.join(args)} on {serial}: {proc.stderr.strip() or proc.stdout.strip()}")
    return proc.stdout.strip()


SENSITIVE_PARTS = ("token", "secret", "credential", "password", "private_key", "api_key")


def redact_secrets(value):
    if isinstance(value, dict):
        return {
            k: ("<redacted>" if any(part in k.lower() for part in SENSITIVE_PARTS) else redact_secrets(v))
            for k, v in value.items()
        }
    if isinstance(value, list):
        return [redact_secrets(item) for item in value]
    return value


def decode_qr_png(png_path: str) -> dict:
    """Decode a QR code from a hub screenshot using ZXing from the local Gradle cache."""
    cache = Path.home() / ".gradle" / "caches" / "modules-2" / "files-2.1" / "com.google.zxing" / "core"
    jars = sorted(cache.glob("3.5.3/*/core-3.5.3.jar"))
    if not jars:
        raise RuntimeError("com.google.zxing:core:3.5.3 not found in the Gradle cache — build the project at least once")
    src = Path(__file__).with_name("DecodeQr.java")
    with tempfile.TemporaryDirectory(prefix="nokcam_qr_") as out_dir:
        cp = str(jars[0])
        subprocess.run(["javac", "-cp", cp, "-d", out_dir, str(src)], check=True, timeout=60)
        sep = ";" if os.name == "nt" else ":"
        proc = subprocess.run(
            ["java", "-cp", f"{cp}{sep}{out_dir}", "DecodeQr", png_path],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=60,
            check=True,
        )
    return json.loads(proc.stdout.strip())


def main() -> int:
    parser = argparse.ArgumentParser(description="Pair nokcam dev devices over ADB without scanning a QR code")
    parser.add_argument("--adb", default="adb", help="Path to adb.exe")
    parser.add_argument("--hub", help="ADB serial of the hub device (debug build)")
    parser.add_argument("--qr-png", help="Path to a PNG screenshot of the hub QR code (if the hub runs a release build)")
    parser.add_argument("--cam", required=True, help="ADB serial of the camera being connected (debug build)")
    parser.add_argument("--role", default="Camera", choices=["Camera", "Console"], help="Role of the node being connected")
    args = parser.parse_args()
    if not args.hub and not args.qr_png:
        parser.error("Specify either --hub (debug hub) or --qr-png (release hub QR screenshot)")

    hub_port = free_port()
    cam_port = free_port()
    created_forwards: list[tuple[str, int]] = []
    try:
        if args.qr_png:
            payload = decode_qr_png(args.qr_png)
        else:
            adb(args.adb, args.hub, "forward", f"tcp:{hub_port}", "tcp:47833")
            created_forwards.append((args.hub, hub_port))
            with urllib.request.urlopen(f"http://127.0.0.1:{hub_port}/lab/pair_payload", timeout=15) as resp:
                offer = json.loads(resp.read().decode("utf-8"))
            payload = offer.get("payload") or {}
            if not offer.get("ok") or not payload.get("code"):
                print(json.dumps(redact_secrets(offer), ensure_ascii=False, indent=2))
                return 1

        adb(args.adb, args.cam, "forward", f"tcp:{cam_port}", "tcp:47833")
        created_forwards.append((args.cam, cam_port))
        req_body = json.dumps(
            {
                "ip": payload.get("ip", ""),
                "code": payload["code"],
                "p2p": payload.get("p2p", ""),
                "role": args.role,
                "zone": "Основная",
            }
        ).encode("utf-8")
        request = urllib.request.Request(
            f"http://127.0.0.1:{cam_port}/lab/pair",
            data=req_body,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        # P2P NAT hole-punching and handshake can take up to 20 seconds.
        with urllib.request.urlopen(request, timeout=35) as resp:
            result = json.loads(resp.read().decode("utf-8"))
        print(json.dumps(redact_secrets(result), ensure_ascii=False, indent=2))
        return 0 if result.get("ok") else 1
    except urllib.error.HTTPError as exc:
        print(f"HTTP {exc.code}: {exc.read().decode('utf-8', errors='replace')}", file=sys.stderr)
        return 1
    except Exception as exc:
        print(f"Auto-pairing error: {exc}", file=sys.stderr)
        return 1
    finally:
        for serial, port in created_forwards:
            try:
                adb(args.adb, serial, "forward", "--remove", f"tcp:{port}")
            except Exception as cleanup_exc:
                print(f"Warning: failed to remove adb forward tcp:{port} on {serial}: {cleanup_exc}", file=sys.stderr)


if __name__ == "__main__":
    sys.exit(main())
