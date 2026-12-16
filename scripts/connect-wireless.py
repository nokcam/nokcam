#!/usr/bin/env python3
"""Подключение к Android 11+ по беспроводной отладке с автопоиском порта через mDNS.

На MIUI / HyperOS порт беспроводной отладки меняется после каждого перезапуска adbd,
а сам adbd засыпает при выключенном экране. Скрипт находит актуальный порт `_adb-tls-connect._tcp`
через `adb mdns services` и включает удержание экрана при питании от USB.

Пример:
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


def find_mdns_endpoint(adb_path: str, ip: str | None, serial: str | None) -> str | None:
    output = adb(adb_path, "mdns", "services", timeout=10)
    for line in output.splitlines():
        if "_adb-tls-connect._tcp" not in line:
            continue
        if serial:
            # Имя службы начинается с adb-<serial>- (например, adb-ecc9ecb1-XXXX._adb-tls-connect._tcp)
            if not re.search(rf"\badb-{re.escape(serial)}-", line):
                continue
        elif ip and f"{ip}:" not in line:
            continue
        match = re.search(r"\b(?:\d{1,3}\.){3}\d{1,3}:\d+\b", line)
        if match:
            return match.group(0)
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Автоподключение к беспроводной отладке по mDNS")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--ip", help="IP-адрес телефона в локальной сети или хот-споте")
    target.add_argument("--serial", help="Серийный номер устройства (adb-номер) для поиска по mDNS без знания IP")
    parser.add_argument("--adb", default="adb", help="Путь к adb.exe")
    parser.add_argument("--no-keep-awake", action="store_true", help="Не менять настройки удержания экрана")
    args = parser.parse_args()

    endpoint = find_mdns_endpoint(args.adb, args.ip, args.serial)
    if not endpoint:
        target_desc = args.ip or args.serial
        print(
            f"Порт _adb-tls-connect для {target_desc} не найден по mDNS. "
            "Разблокируйте экран телефона один раз и повторите команду.",
            file=sys.stderr,
        )
        return 1

    print(adb(args.adb, "connect", endpoint))
    serial = endpoint
    # Разбудить экран и снять незащищённый кейгард после подключения.
    adb(args.adb, "-s", serial, "shell", "input", "keyevent", "224")
    adb(args.adb, "-s", serial, "shell", "wm", "dismiss-keyguard")

    if not args.no_keep_awake:
        # Не давать MIUI/HyperOS усыплять отладку при подключённом питании и держать экран дольше.
        adb(args.adb, "-s", serial, "shell", "settings", "put", "global", "stay_on_while_plugged_in", "3")
        adb(args.adb, "-s", serial, "shell", "settings", "put", "system", "screen_off_timeout", "600000")
        adb(args.adb, "-s", serial, "shell", "settings", "put", "global", "wifi_sleep_policy", "2")
        adb(args.adb, "-s", serial, "shell", "svc", "power", "stayon", "true")

    print(f"Готово: {serial}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
