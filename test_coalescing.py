"""Provider-free HTTP regression and reproducible concurrent-request experiment."""

import argparse
import concurrent.futures
import http.client
import http.server
import json
import os
import platform
from pathlib import Path
import socket
import statistics
import subprocess
import tempfile
import threading
import time


ROOT = Path(__file__).resolve().parent


def check_proxy_port_available(port=8080):
    with socket.socket() as probe:
        if os.name != "nt":
            # A stopped fixture can leave TIME_WAIT sockets on Unix. Reuse
            # those, while bind still rejects a live listener (no REUSEPORT).
            # Do not set this on Windows, where it can steal an occupied port.
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        probe.bind(("127.0.0.1", port))


class Upstream(http.server.ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 256

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.condition = threading.Condition()
        self.calls = 0
        self.release = threading.Event()
        self.mode = "ok"
        self.delay = 0.25


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        with self.server.condition:
            self.server.calls += 1
            self.server.condition.notify_all()
        if not self.server.release.wait(10):
            self.send_error(504)
            return
        # Explicit artificial upstream latency; this is not a provider benchmark.
        time.sleep(self.server.delay)
        mode = self.server.mode
        body = json.dumps({"choices": [{"message": {"content": "local mock result"}}],
                           "credential": self.headers.get("Authorization", ""),
                           "model": payload.get("model")}).encode()
        if payload.get("stream"):
            body = b'data: {"choices":[{"delta":{"content":"local stream"}}]}\n\ndata: [DONE]\n\n'
        if mode.startswith("oversized"):
            body = b"x" * 4096
        if mode == "binary":
            body = b"\xff" * 200
        if mode in ("fail", "rate_limit"):
            body = b'{"error":"mock upstream failure"}'
        self.send_response(500 if mode == "fail" else 429 if mode == "rate_limit" else 200)
        self.send_header("Content-Type", "text/event-stream" if payload.get("stream") else "application/json")
        if mode != "oversized_unknown_length":
            self.send_header("Content-Length", str(len(body) + 10 if mode == "truncated" else len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except ConnectionError:
            pass

    def log_message(self, *_):
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--coalescing", choices=["on", "off"], default="on")
    parser.add_argument("--clients", type=int, default=100)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--suite", action="store_true", help="also run HTTP failure/isolation regressions")
    args = parser.parse_args()
    if not 1 <= args.clients <= 128:
        parser.error("clients must be between1 and128")
    binary = Path(os.environ.get("STACK_INTERCEPT_TEST_BIN", ROOT / "target/debug/stack-intercept"))
    if os.name == "nt" and binary.suffix != ".exe":
        binary = binary.with_suffix(".exe")
    if not binary.is_file():
        raise SystemExit(f"Build the proxy or set STACK_INTERCEPT_TEST_BIN: {binary}")
    check_proxy_port_available()
    upstream = Upstream()
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("STACK_INTERCEPT_") and k not in ("DEEPSEEK_API_KEY", "OPENAI_API_KEY")}
    env.update({"STACK_INTERCEPT_CACHE_MODE": "exact",
                "STACK_INTERCEPT_UPSTREAM_URL": f"http://127.0.0.1:{upstream.server_port}",
                "STACK_INTERCEPT_DISABLE_PERSISTENCE": "true",
                "STACK_INTERCEPT_REACTIVE_FAILOVER": "false",
                "STACK_INTERCEPT_COALESCE_REQUESTS": str(args.coalescing == "on").lower(),
                "STACK_INTERCEPT_ADMIN_KEY": "local-coalescing-test"})
    sent = 0
    sent_condition = threading.Condition()
    barrier = threading.Barrier(args.clients)
    payload = json.dumps({"model": "mock-model", "temperature": 0,
                          "messages": [{"role": "user", "content": "coalescing regression"}]}).encode()

    def call():
        nonlocal sent
        conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=15)
        barrier.wait(timeout=10)
        start = time.perf_counter()
        try:
            conn.request("POST", "/v1/chat/completions", body=payload,
                         headers={"Content-Type": "application/json", "Authorization": "Bearer local-dummy"})
            with sent_condition:
                sent += 1
                sent_condition.notify_all()
            response = conn.getresponse()
            data = response.read()
            return {"status": response.status, "body": data.decode(),
                    "shared": response.getheader("x-stack-intercept-coalesced"),
                    "latency_ms": (time.perf_counter() - start) * 1000}
        finally:
            conn.close()

    with tempfile.TemporaryFile(mode="w+b") as log:
        proc = subprocess.Popen([str(binary)], env=env, cwd=ROOT, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 15
            while True:
                if proc.poll() is not None:
                    log.seek(0)
                    raise RuntimeError("Proxy exited: " + log.read().decode(errors="replace")[-3000:])
                try:
                    with socket.create_connection(("127.0.0.1", 8080), timeout=.2):
                        break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("Proxy did not become ready")
                    time.sleep(.02)
            with concurrent.futures.ThreadPoolExecutor(max_workers=args.clients) as pool:
                futures = [pool.submit(call) for _ in range(args.clients)]
                with sent_condition:
                    ready = sent_condition.wait_for(lambda: sent == args.clients, timeout=12)
                if not ready:
                    raise TimeoutError("Not all clients dispatched their request")
                upstream.release.set()
                results = [f.result(timeout=20) for f in futures]
            latencies = sorted(x["latency_ms"] for x in results)
            report = {"coalescing": args.coalescing, "clients": args.clients,
                      "platform": platform.platform(), "logical_cpus": os.cpu_count(),
                      "python": platform.python_version(), "profile": "debug",
                      "upstream_calls": upstream.calls, "successful_responses": sum(x["status"] == 200 for x in results),
                      "unique_response_bodies": len({x["body"] for x in results}),
                      "shared_response_headers": sum(x["shared"] == "true" for x in results),
                      "latency_ms_p50": round(statistics.median(latencies), 3),
                      "latency_ms_p95": round(latencies[max(0, int(len(latencies) * .95) - 1)], 3),
                      "artificial_upstream_delay_ms": 250,
                      "scope": "one process, local mock, no provider calls; not production performance or savings"}
            if args.output:
                args.output.parent.mkdir(parents=True, exist_ok=True)
                args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            print(json.dumps(report), flush=True)
            assert report["successful_responses"] == args.clients, report
            assert report["unique_response_bodies"] == 1, report
            if args.coalescing == "on":
                assert upstream.calls == 1, f"Expected one upstream execution, observed{upstream.calls}"
        finally:
            upstream.release.set()
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            upstream.shutdown()
            upstream.server_close()
    if args.suite:
        from test_coalescing_failures import run_suite
        run_suite(binary)


if __name__ == "__main__":
    main()
