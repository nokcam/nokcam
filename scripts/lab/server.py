"""Local nokcam diagnostic bench: checks connectivity and the MJPEG stream from phones to the PC.

Run: python scripts/lab/server.py
Open: http://127.0.0.1:8899/
Does not request PC camera/microphone access — only reads HTTP streams from phones.
"""

from __future__ import annotations

import argparse
import json
import socket
import struct
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LAB_DIR = Path(__file__).resolve().parent


def jpeg_size(data: bytes) -> tuple[int, int] | None:
    """Extract width and height from JPEG SOF0..SOF15 markers (excluding DHT/DAC/RST)."""
    if len(data) < 4 or data[:2] != b"\xff\xd8":
        return None
    pos = 2
    while pos + 9 < len(data):
        if data[pos] != 0xFF:
            pos += 1
            continue
        marker = data[pos + 1]
        if marker in (0xD8, 0xD9) or 0xD0 <= marker <= 0xD7 or marker == 0x01:
            pos += 2
            continue
        seg_len = struct.unpack(">H", data[pos + 2 : pos + 4])[0]
        if 0xC0 <= marker <= 0xCF and marker not in (0xC4, 0xC8, 0xCC):
            height, width = struct.unpack(">HH", data[pos + 5 : pos + 9])
            return width, height
        pos += 2 + seg_len
    return None


def probe_camera(host: str, port: int, seconds: float) -> dict:
    """Check TCP, /ping, and the real /preview/stream frame rate directly over LAN."""
    result: dict = {"host": host, "port": port, "ok": False, "steps": []}

    t0 = time.perf_counter()
    try:
        with socket.create_connection((host, port), timeout=3.0):
            tcp_ms = round((time.perf_counter() - t0) * 1000, 1)
        result["steps"].append({"step": "tcp", "ok": True, "ms": tcp_ms})
    except OSError as exc:
        result["steps"].append({"step": "tcp", "ok": False, "error": f"{type(exc).__name__}: {exc}"})
        return result

    t1 = time.perf_counter()
    try:
        req = urllib.request.Request(f"http://{host}:{port}/ping", headers={"Connection": "close"})
        with urllib.request.urlopen(req, timeout=3.0) as resp:
            ping_ms = round((time.perf_counter() - t1) * 1000, 1)
            body = json.loads(resp.read().decode("utf-8"))
        result["steps"].append({"step": "ping", "ok": True, "ms": ping_ms, "http": resp.status, "body": body})
    except (OSError, urllib.error.URLError, ValueError) as exc:
        result["steps"].append({"step": "ping", "ok": False, "error": f"{type(exc).__name__}: {exc}"})
        return result

    frames = 0
    intervals: list[float] = []
    total_bytes = 0
    resolution = None
    stream_error = None
    t_start = time.perf_counter()
    last_frame_at: float | None = None
    buffer = b""
    marker = b"--nokcamframe\r\n"

    try:
        req = urllib.request.Request(f"http://{host}:{port}/preview/stream", headers={"Connection": "close"})
        with urllib.request.urlopen(req, timeout=4.0) as resp:
            if resp.status != 200:
                raise OSError(f"HTTP {resp.status}")
            while time.perf_counter() - t_start < seconds:
                chunk = resp.read(16 * 1024)
                if not chunk:
                    stream_error = "Stream closed early by the phone"
                    break
                buffer += chunk
                while True:
                    idx = buffer.find(marker)
                    if idx < 0:
                        if len(buffer) > 65536:
                            buffer = buffer[-256:]
                        break
                    header_end = buffer.find(b"\r\n\r\n", idx)
                    if header_end < 0:
                        break
                    headers = buffer[idx + len(marker) : header_end].decode("latin-1", errors="replace")
                    content_len = 0
                    for line in headers.split("\r\n"):
                        if line.lower().startswith("content-length:"):
                            content_len = int(line.split(":", 1)[1].strip())
                    jpeg_start = header_end + 4
                    if content_len <= 0 or len(buffer) < jpeg_start + content_len:
                        if content_len <= 0:
                            buffer = buffer[jpeg_start:]
                            continue
                        break
                    jpeg = buffer[jpeg_start : jpeg_start + content_len]
                    buffer = buffer[jpeg_start + content_len :]
                    frames += 1
                    total_bytes += content_len
                    if resolution is None:
                        resolution = jpeg_size(jpeg)
                    now = time.perf_counter()
                    if last_frame_at is not None:
                        intervals.append(round((now - last_frame_at) * 1000, 1))
                    last_frame_at = now
    except (OSError, urllib.error.URLError, ValueError) as exc:
        stream_error = f"{type(exc).__name__}: {exc}"

    elapsed = time.perf_counter() - t_start
    fps = round((frames - 1) / sum(intervals) * 1000, 1) if intervals else 0.0
    result["steps"].append(
        {
            "step": "mjpeg",
            "ok": stream_error is None and frames > 0,
            "frames": frames,
            "seconds": round(elapsed, 2),
            "fps": fps,
            "avg_frame_ms": round(sum(intervals) / len(intervals), 1) if intervals else None,
            "max_frame_ms": max(intervals) if intervals else None,
            "resolution": f"{resolution[0]}x{resolution[1]}" if resolution else None,
            "kbps": round(total_bytes * 8 / elapsed / 1000, 1) if elapsed > 0 else 0,
            "error": stream_error,
        }
    )
    result["ok"] = all(s["ok"] for s in result["steps"])
    return result


class LabHandler(BaseHTTPRequestHandler):
    server_version = "nokcam-lab/0.1"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt: str, *args: object) -> None:
        print(f"[lab] {self.address_string()} {fmt % args}", flush=True)

    def do_GET(self) -> None:  # noqa: N802 (standard BaseHTTPRequestHandler interface)
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path == "/":
            self._send_file(LAB_DIR / "index.html", "text/html; charset=utf-8")
        elif parsed.path == "/api/probe":
            params = urllib.parse.parse_qs(parsed.query)
            host = params.get("host", ["127.0.0.1"])[0]
            port = int(params.get("port", ["47833"])[0])
            seconds = float(params.get("seconds", ["3"])[0])
            try:
                data = probe_camera(host, port, seconds)
            except Exception as exc:  # protect the HTTP handler against an unexpected parser failure
                data = {"ok": False, "host": host, "port": port, "error": f"{type(exc).__name__}: {exc}"}
            payload = json.dumps(data, ensure_ascii=False).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(payload)
        elif parsed.path.startswith("/peer/"):
            self._proxy_peer("GET", parsed.path.removeprefix("/peer/"), b"")
        elif parsed.path == "/api/h264":
            params = urllib.parse.parse_qs(parsed.query)
            host = params.get("host", ["127.0.0.1"])[0]
            port = int(params.get("port", ["47833"])[0])
            self._proxy_h264(host, port)
        else:
            self.send_error(404, "Not found")

    def _proxy_h264(self, host: str, port: int) -> None:
        """Proxy the binary H.264 stream (NOKH) from the phone or local iroh bridge port."""
        try:
            req = urllib.request.Request(f"http://{host}:{port}/preview/h264", headers={"Connection": "close"})
            resp = urllib.request.urlopen(req, timeout=15.0)
        except (OSError, urllib.error.URLError) as exc:
            payload = json.dumps({"ok": False, "error": f"{type(exc).__name__}: {exc}"}).encode("utf-8")
            self.send_response(502)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        with resp:
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            try:
                while True:
                    chunk = resp.read1(16 * 1024)
                    if not chunk:
                        break
                    self.wfile.write(f"{len(chunk):X}\r\n".encode("ascii"))
                    self.wfile.write(chunk)
                    self.wfile.write(b"\r\n")
                    self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, OSError) as exc:
                self.log_message("H.264 client disconnected: %s", type(exc).__name__)

    def do_POST(self) -> None:  # noqa: N802
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path.startswith("/peer/"):
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(min(length, 2_000_000))
            self._proxy_peer("POST", parsed.path.removeprefix("/peer/"), body)
        elif parsed.path in ("/api/webrtc", "/api/webrtc_stop"):
            params = urllib.parse.parse_qs(parsed.query)
            host = params.get("host", ["127.0.0.1"])[0]
            port = int(params.get("port", ["47833"])[0])
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(min(length, 200_000))
            target = "/lab/webrtc" if parsed.path == "/api/webrtc" else "/lab/webrtc/stop"
            if parsed.path == "/api/webrtc":
                try:
                    payload_in = json.loads(body.decode("utf-8"))
                    # Chrome hides the local IP behind an mDNS .local name that Android WebRTC cannot resolve without Bonjour.
                    # Substitute the PC's real LAN IP for the diagnostic SDP, since that is where the connection comes from.
                    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
                        probe.connect((host, port))
                        pc_ip = probe.getsockname()[0]
                    sdp = payload_in.get("sdp", "")
                    import re
                    sdp, n_sub = re.subn(r"[0-9a-fA-F-]{36}\.local", pc_ip, sdp)
                    payload_in["sdp"] = sdp
                    body = json.dumps(payload_in).encode("utf-8")
                    self.log_message("SDP lab rewrite: %s candidates -> %s", n_sub, pc_ip)
                except (ValueError, OSError) as exc:
                    self.log_message("SDP lab rewrite skipped: %s", exc)
            try:
                req = urllib.request.Request(
                    f"http://{host}:{port}{target}",
                    data=body if parsed.path == "/api/webrtc" else b"{}",
                    headers={"Content-Type": "application/json", "Connection": "close"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=15.0) as resp:
                    payload = resp.read()
                self.send_response(200)
            except (OSError, urllib.error.URLError) as exc:
                payload = json.dumps({"ok": False, "error": f"{type(exc).__name__}: {exc}"}).encode("utf-8")
                self.send_response(502)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        else:
            self.send_error(404, "Not found")

    def _proxy_peer(self, method: str, subpath: str, body: bytes) -> None:
        """Proxy to the local lab_peer node (127.0.0.1:47990) on the PC."""
        target_path = f"lab/{subpath}" if subpath.startswith("push_") else subpath
        try:
            req = urllib.request.Request(
                f"http://127.0.0.1:47990/{target_path}",
                data=body if method == "POST" else None,
                headers={"Content-Type": "application/octet-stream", "Connection": "close"},
                method=method,
            )
            with urllib.request.urlopen(req, timeout=5.0) as resp:
                payload = resp.read()
                ctype = resp.headers.get("Content-Type", "application/json")
                code = resp.status
        except urllib.error.HTTPError as exc:
            payload = exc.read()
            ctype = "application/json; charset=utf-8"
            code = exc.code
        except OSError as exc:
            payload = json.dumps({"ok": False, "error": f"lab_peer is not running: {exc}"}).encode("utf-8")
            ctype = "application/json; charset=utf-8"
            code = 502
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def _send_file(self, path: Path, content_type: str) -> None:
        try:
            data = path.read_bytes()
        except OSError as exc:
            self.send_error(500, f"{type(exc).__name__}: {exc}")
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)


def main() -> None:
    parser = argparse.ArgumentParser(description="nokcam diagnostic bench")
    parser.add_argument("--host", default="127.0.0.1", help="Listen address (0.0.0.0 for access from phones)")
    parser.add_argument("--port", type=int, default=8899, help="Web page port")
    args = parser.parse_args()

    httpd = ThreadingHTTPServer((args.host, args.port), LabHandler)
    print(f"nokcam bench running: http://{args.host}:{args.port}/ (Ctrl+C to stop)", flush=True)
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("Stopping bench", flush=True)
    finally:
        httpd.server_close()


if __name__ == "__main__":
    main()
