"""Real-HTTP failure and isolation cases for the opt-in coalescer; local mocks only."""

import http.client
import json
import os
import socket
import subprocess
import tempfile
import threading
import time
import unittest

from test_coalescing import ROOT, Upstream


def payload(text="hello"):
    return {"model": "mock-model", "temperature": 0,
            "messages": [{"role": "user", "content": text}]}


def send(data, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", 8080, timeout=8)
    connection.request("POST", "/v1/chat/completions", json.dumps(data),
                       {"Content-Type": "application/json", "Authorization": "Bearer local-a", **(headers or {})})
    return connection


def receive(connection):
    try:
        result = connection.getresponse()
        return result.status, dict(result.getheaders()), result.read()
    finally:
        connection.close()


class Fixture:
    def __init__(self, binary, **settings):
        self.binary = binary
        self.settings = settings
        self.upstream = Upstream()
        self.fallback = None
        self.proc = None
        self.log = None

    def wait_calls(self, count):
        with self.upstream.condition:
            if not self.upstream.condition.wait_for(lambda: self.upstream.calls >= count, timeout=4):
                raise AssertionError(f"expected{count} upstream calls, got{self.upstream.calls}")

    def __enter__(self):
        threading.Thread(target=self.upstream.serve_forever, daemon=True).start()
        env = {k: v for k, v in os.environ.items()
               if not k.startswith("STACK_INTERCEPT_") and k not in ("DEEPSEEK_API_KEY", "OPENAI_API_KEY")}
        env.update({"STACK_INTERCEPT_COALESCE_REQUESTS": "true",
                    "STACK_INTERCEPT_CACHE_MODE": "exact", "STACK_INTERCEPT_DISABLE_PERSISTENCE": "true",
                    "STACK_INTERCEPT_ADMIN_KEY": "local-coalescing-test", "STACK_INTERCEPT_REACTIVE_FAILOVER": "false",
                    "STACK_INTERCEPT_TENANT_ID_HEADER": "x-tenant",
                    "STACK_INTERCEPT_UPSTREAM_URL": f"http://127.0.0.1:{self.upstream.server_port}"})
        if self.settings.pop("fallback", False):
            self.fallback = Upstream()
            self.fallback.release.set()
            threading.Thread(target=self.fallback.serve_forever, daemon=True).start()
            env.update({"STACK_INTERCEPT_REACTIVE_FAILOVER": "true",
                        "STACK_INTERCEPT_FALLBACK_URL": f"http://127.0.0.1:{self.fallback.server_port}",
                        "STACK_INTERCEPT_FALLBACK_API_KEY": "local-fallback",
                        "STACK_INTERCEPT_FAILOVER_MODEL": "mock-fallback"})
        env.update(self.settings)
        self.log = tempfile.TemporaryFile(mode="w+b")
        self.proc = subprocess.Popen([str(self.binary)], cwd=ROOT, env=env, stdout=self.log, stderr=self.log)
        deadline = time.monotonic() + 10
        try:
            while True:
                if self.proc.poll() is not None:
                    self.log.seek(0)
                    raise RuntimeError(self.log.read().decode(errors="replace")[-1500:])
                try:
                    with socket.create_connection(("127.0.0.1", 8080), timeout=.1):
                        return self
                except OSError:
                    if time.monotonic() > deadline:
                        raise TimeoutError("fixture proxy did not start")
                    time.sleep(.02)
        except BaseException:
            self.__exit__(None, None, None)
            raise

    def __exit__(self, *_):
        self.upstream.release.set()
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=4)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=4)
        self.upstream.shutdown()
        self.upstream.server_close()
        if self.fallback:
            self.fallback.release.set()
            self.fallback.shutdown()
            self.fallback.server_close()
        if self.log:
            self.log.close()


class HttpCoalescingTests(unittest.TestCase):
    binary = None

    def fixture(self, **settings):
        return Fixture(self.binary, **settings)

    def test_admin_config_reports_coalescing_settings(self):
        with self.fixture(STACK_INTERCEPT_COALESCE_MAX_IN_FLIGHT="3"):
            conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=4)
            conn.request("GET", "/admin/config", headers={"x-admin-key": "local-coalescing-test"})
            status, _, body = receive(conn)
            self.assertEqual(status, 200)
            config = json.loads(body)
            self.assertIn("coalesce_requests", config)
            self.assertTrue(config["coalesce_requests"])
            self.assertEqual(config["coalesce_max_in_flight"], 3)
            self.assertEqual(config["coalesce_max_callers_per_key"], 128)
            self.assertEqual(config["coalesce_timeout_secs"], 30)
            self.assertEqual(config["coalesce_max_response_bytes"], 2097152)

    def test_credentials_and_tenants_stay_isolated_in_warm_cache(self):
        with self.fixture() as f:
            f.upstream.release.set()
            for tenant in ("alpha", "beta"):
                for credential in ("Bearer local-a", "Bearer local-b"):
                    headers = {"Authorization": credential, "x-tenant": tenant}
                    for _ in range(2):
                        status, _, body = receive(send(payload(), headers))
                        self.assertEqual(status, 200)
                        self.assertEqual(json.loads(body)["credential"], credential)
            self.assertEqual(f.upstream.calls, 4)

    def test_raw_tenant_bytes_and_presence_are_isolated_in_warm_cache(self):
        with self.fixture() as f:
            f.upstream.release.set()
            for headers in ({}, {"x-tenant": ""}, {"x-tenant": "\x80"}, {"x-tenant": "\x81"}):
                with self.subTest(tenant=repr(headers)):
                    for attempt in range(2):
                        status, result_headers, _ = receive(send(payload(), headers))
                        self.assertEqual(status, 200)
                        self.assertEqual(result_headers.get("x-stack-intercept"), "miss" if attempt == 0 else "hit")
            self.assertEqual(f.upstream.calls, 4)

    def test_first_connection_cancellation_does_not_cancel_follower(self):
        with self.fixture() as f:
            first = send(payload())
            f.wait_calls(1)
            second = send(payload())
            first.close()
            f.upstream.release.set()
            status, headers, _ = receive(second)
            self.assertEqual(status, 200)
            self.assertEqual(headers.get("x-stack-intercept-coalesced"), "true")
            self.assertEqual(f.upstream.calls, 1)

    def test_key_and_caller_limits_reject_and_recover(self):
        with self.fixture(STACK_INTERCEPT_COALESCE_MAX_IN_FLIGHT="1",
                          STACK_INTERCEPT_COALESCE_MAX_CALLERS_PER_KEY="2") as f:
            first = send(payload())
            f.wait_calls(1)
            second = send(payload())
            status, headers, _ = receive(send(payload("different")))
            self.assertEqual(status, 503)
            self.assertEqual(headers.get("retry-after"), "1")
            self.assertEqual(receive(send(payload()))[0], 503)
            f.upstream.release.set()
            self.assertEqual(receive(first)[0], 200)
            self.assertEqual(receive(second)[0], 200)
            self.assertEqual(receive(send(payload("different")))[0], 200)
            self.assertEqual(f.upstream.calls, 2)

    def test_timeout_wakes_callers_and_releases_capacity(self):
        with self.fixture(STACK_INTERCEPT_COALESCE_TIMEOUT_SECS="1") as f:
            first = send(payload())
            f.wait_calls(1)
            second = send(payload())
            self.assertEqual(receive(first)[0], 504)
            self.assertEqual(receive(second)[0], 504)
            f.upstream.release.set()
            self.assertEqual(receive(send(payload()))[0], 200)
            self.assertEqual(f.upstream.calls, 2)

    def test_upstream_http_failure_is_shared_but_not_cached(self):
        with self.fixture() as f:
            f.upstream.mode = "fail"
            first = send(payload())
            f.wait_calls(1)
            second = send(payload())
            f.upstream.release.set()
            self.assertEqual(receive(first)[0], 500)
            self.assertEqual(receive(second)[0], 500)
            self.assertEqual(f.upstream.calls, 1)
            f.upstream.mode = "ok"
            self.assertEqual(receive(send(payload()))[0], 200)
            self.assertEqual(f.upstream.calls, 2)

    def test_truncated_or_oversized_body_is_not_cached(self):
        for mode in ("truncated", "oversized", "oversized_unknown_length"):
            with self.subTest(mode=mode), self.fixture(STACK_INTERCEPT_COALESCE_MAX_RESPONSE_BYTES="256") as f:
                f.upstream.mode = mode
                first = send(payload())
                f.wait_calls(1)
                second = send(payload())
                f.upstream.release.set()
                self.assertEqual(receive(first)[0], 502)
                self.assertEqual(receive(second)[0], 502)
                self.assertEqual(f.upstream.calls, 1)
                f.upstream.mode = "ok"
                self.assertEqual(receive(send(payload()))[0], 200)
                self.assertEqual(f.upstream.calls, 2)

    def test_bounded_response_preserves_raw_bytes_on_miss_and_hit(self):
        with self.fixture(STACK_INTERCEPT_COALESCE_MAX_RESPONSE_BYTES="256") as f:
            f.upstream.mode = "binary"
            f.upstream.release.set()
            for _ in range(2):
                status, _, body = receive(send(payload()))
                self.assertEqual(status, 200)
                self.assertEqual(body, b"\xff" * 200)
            self.assertEqual(f.upstream.calls, 1)

    def test_one_shared_failover_preserves_actual_route_headers(self):
        with self.fixture(fallback=True) as f:
            f.upstream.mode = "rate_limit"
            first = send(payload())
            f.wait_calls(1)
            second = send(payload())
            f.upstream.release.set()
            for conn in (first, second):
                status, headers, body = receive(conn)
                self.assertEqual(status, 200)
                self.assertEqual(headers.get("x-stack-intercept-route"), "fallback")
                self.assertEqual(headers.get("x-stack-intercept-routed-model"), "mock-fallback")
                self.assertEqual(json.loads(body)["model"], "mock-fallback")
            self.assertEqual(f.upstream.calls, 1)
            self.assertEqual(f.fallback.calls, 1)

    def test_different_payloads_are_independent_flights(self):
        with self.fixture() as f:
            first = send(payload("first"))
            f.wait_calls(1)
            second = send(payload("second"))
            f.wait_calls(2)
            f.upstream.release.set()
            self.assertEqual(receive(first)[0], 200)
            self.assertEqual(receive(second)[0], 200)
            self.assertEqual(f.upstream.calls, 2)

    def test_routing_opt_out_is_isolated_with_a_warm_cache(self):
        with self.fixture(fallback=True, STACK_INTERCEPT_ALLOW_MODEL_REWRITE="true") as f:
            f.upstream.release.set()
            data = {**payload(), "model": "gpt-4o"}
            for _ in range(2):
                self.assertEqual(receive(send(data))[1].get("x-stack-intercept-route"), "fallback")
                self.assertEqual(receive(send(data, {"x-stack-intercept-no-route": "true"}))[1].get("x-stack-intercept-route"), "passthrough")
            self.assertEqual(f.upstream.calls, 1)
            self.assertEqual(f.fallback.calls, 1)

    def test_primary_recovery_does_not_relabel_a_cached_fallback_body(self):
        with self.fixture(fallback=True) as f:
            f.upstream.mode = "rate_limit"
            f.upstream.release.set()
            status, headers, body = receive(send(payload()))
            self.assertEqual(status, 200)
            self.assertEqual(headers.get("x-stack-intercept-route"), "fallback")
            self.assertEqual(json.loads(body)["model"], "mock-fallback")
            f.upstream.mode = "ok"
            status, headers, body = receive(send(payload()))
            self.assertEqual(status, 200)
            self.assertEqual(headers.get("x-stack-intercept-route"), "passthrough")
            self.assertEqual(json.loads(body)["model"], "mock-model")
            self.assertEqual(f.upstream.calls, 2)
            self.assertEqual(f.fallback.calls, 1)

    def test_noneligible_requests_bypass_the_registry(self):
        variants = [({"stream": True}, {}), ({"temperature": .7}, {}),
                    ({"cache_control": "no_store"}, {}), ({"tools": [{"type": "function"}]}, {}),
                    ({}, {"STACK_INTERCEPT_CACHE_MODE": "off"}),
                    ({}, {"STACK_INTERCEPT_COALESCE_REQUESTS": "false"})]
        for changes, settings in variants:
            with self.subTest(changes=changes, settings=settings), self.fixture(**settings) as f:
                data = {**payload(), **changes}
                first = send(data)
                f.wait_calls(1)
                second = send(data)
                f.wait_calls(2)
                f.upstream.release.set()
                for conn in (first, second):
                    status, headers, body = receive(conn)
                    self.assertEqual(status, 200)
                    self.assertNotIn("x-stack-intercept-coalesced", headers)
                    if data.get("stream"):
                        self.assertIn(b"data: [DONE]", body)

    def test_interrupted_stream_keeps_existing_sse_error_behavior(self):
        with self.fixture() as f:
            f.upstream.mode = "truncated"
            f.upstream.release.set()
            data = {**payload(), "stream": True}
            status, headers, body = receive(send(data))
            self.assertEqual(status, 200)
            self.assertEqual(headers.get("content-type"), "text/event-stream")
            self.assertIn(b"Upstream stream error", body)
            self.assertNotIn("x-stack-intercept-coalesced", headers)
            f.upstream.mode = "ok"
            self.assertEqual(receive(send(data))[0], 200)
            self.assertEqual(f.upstream.calls, 2)


def run_suite(binary):
    HttpCoalescingTests.binary = binary
    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(HttpCoalescingTests))
    if not result.wasSuccessful():
        raise SystemExit(1)
