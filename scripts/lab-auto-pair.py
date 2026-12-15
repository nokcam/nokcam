#!/usr/bin/env python3
"""Автоматическое сопряжение dev-устройств nokcam без сканирования QR-кода камерой.

Использует debug-only эндпоинты /lab/pair_payload (на хабе) и /lab/pair (на камере)
через временный `adb forward`. В релизной сборке эти эндпоинты отсутствуют (404).

Пример:
  python scripts/lab-auto-pair.py --adb D:/AI/tools/platform-tools/adb.exe \
      --hub 7f62be53 --cam 192.168.31.102:38799
"""

import argparse
import json
import socket
import subprocess
import sys
import urllib.error
import urllib.request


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
        raise RuntimeError(f"adb {' '.join(args)} на {serial}: {proc.stderr.strip() or proc.stdout.strip()}")
    return proc.stdout.strip()


def redact_secrets(value):
    if isinstance(value, dict):
        return {
            k: ("<скрыто>" if k in {"shared_secret", "secret", "token"} else redact_secrets(v))
            for k, v in value.items()
        }
    if isinstance(value, list):
        return [redact_secrets(item) for item in value]
    return value


def main() -> int:
    parser = argparse.ArgumentParser(description="Сопряжение dev-устройств nokcam по ADB без сканирования QR")
    parser.add_argument("--adb", default="adb", help="Путь к adb.exe")
    parser.add_argument("--hub", required=True, help="ADB-серийник головного устройства (debug-сборка)")
    parser.add_argument("--cam", required=True, help="ADB-серийник подключаемой камеры (debug-сборка)")
    parser.add_argument("--role", default="Camera", choices=["Camera", "Console"], help="Роль подключаемого узла")
    args = parser.parse_args()

    hub_port = free_port()
    cam_port = free_port()
    created_forwards: list[tuple[str, int]] = []
    try:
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
        # Через P2P пробитие NAT и рукопожатие могут занять до 20 секунд.
        with urllib.request.urlopen(request, timeout=35) as resp:
            result = json.loads(resp.read().decode("utf-8"))
        print(json.dumps(redact_secrets(result), ensure_ascii=False, indent=2))
        return 0 if result.get("ok") else 1
    except urllib.error.HTTPError as exc:
        print(f"HTTP {exc.code}: {exc.read().decode('utf-8', errors='replace')}", file=sys.stderr)
        return 1
    except Exception as exc:
        print(f"Ошибка автосопряжения: {exc}", file=sys.stderr)
        return 1
    finally:
        for serial, port in created_forwards:
            try:
                adb(args.adb, serial, "forward", "--remove", f"tcp:{port}")
            except Exception as cleanup_exc:
                print(f"Предупреждение: не удалось снять adb forward tcp:{port} на {serial}: {cleanup_exc}", file=sys.stderr)


if __name__ == "__main__":
    sys.exit(main())
