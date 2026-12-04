# Concurrent requests without duplicate in-flight work

StackIntercept can share one in-flight execution for identical cache-eligible,
non-streaming requests within a single process. This is an opt-in concurrency
feature, not a distributed lock or a provider-side exactly-once guarantee.

## Why a cache is insufficient

A response cache only helps after a response exists. If 100 identical requests
arrive before the first upstream response, all 100 can miss and call the provider.
The original provider-free regression reproduced exactly that: 100 successful
responses caused 100 local mock upstream calls. With the coalescer enabled, the
same workload returned 100 successful responses from one upstream execution;
99 callers joined the initiating caller's flight.

These are counted local HTTP calls, not provider invoices or measured dollar
savings. The before/after artifacts live in `docs/benchmarks/`.

## Enable and inspect

```powershell
$env:STACK_INTERCEPT_COALESCE_REQUESTS = "true"
cargo run
```

The equivalent TOML setting is `coalesce_requests = true`. Configuration follows
the existing defaults → TOML → environment precedence. Defaults:

| Environment setting | Default | Meaning |
| --- | ---: | --- |
| `STACK_INTERCEPT_COALESCE_REQUESTS` | `false` | Opt in |
| `STACK_INTERCEPT_COALESCE_MAX_IN_FLIGHT` | `64` | Active distinct request keys |
| `STACK_INTERCEPT_COALESCE_MAX_CALLERS_PER_KEY` | `128` | Total callers for a key, including the initiator |
| `STACK_INTERCEPT_COALESCE_TIMEOUT_SECS` | `30` | Producer deadline |
| `STACK_INTERCEPT_COALESCE_MAX_RESPONSE_BYTES` | `2097152` | Upstream body limit for participating requests |

Numeric limits must be positive. TOML rejects zero; invalid environment values
warn and preserve the preceding valid value. `/admin/config` exposes the active
settings using the existing admin authentication rules.

`x-stack-intercept-coalesced: true` means this caller joined an existing flight;
`false` means it started that flight or received a locally generated coalescing
error. A later ordinary cache hit can therefore report `false`. Status, body and
route headers from a shared upstream response are preserved for every caller.

## Architecture

```mermaid
flowchart TD
    A[HTTP request] --> B{Enabled and eligible JSON?}
    B -->|No| C[Existing handler and raw SSE path]
    B -->|Yes| D[Isolated request key]
    D --> E{Bounded registry admission}
    E -->|Existing key| F[Subscribe to result]
    E -->|New key| G[Detached producer with deadline]
    E -->|Full| H[503 and Retry-After]
    G --> I[Existing cache, routing and failover logic]
    I --> J[Bounded body collection before caching]
    J --> K[Publish shared bytes and release entry]
    K --> F
    F --> L[Per-caller HTTP response]
```

The registry is a mutex-protected map. It holds the mutex only during admission
and publication; network I/O and waiting occur outside it. A Tokio watch channel
retains each terminal result, including when publication races subscription.
Bodies use reference-counted bytes rather than one body allocation per follower.
A producer guard publishes an abort result and removes its entry if its task
panics or is dropped.

Request keys include canonical JSON, credential identity, the configured tenant
header and routing/semantic-cache opt-out headers. Headers are length-framed
before hashing, and raw credentials are not stored in keys. When this feature is
enabled, response-cache namespaces also include a length-framed fingerprint of
the raw authorization and tenant bytes, including header presence. Empty,
absent and non-ASCII tenant values stay distinct even when a display label cannot
represent them. A warm cache cannot defeat this identity isolation. Unscoped snapshots are
not reused by these scoped keys. Tenant labels should be supplied by a trusted
gateway; coalescing does not authenticate a claimed tenant.

## Cancellation, errors and bounds

- A caller disconnect does not own the producer. Other callers keep waiting for
  the same execution. If every caller disconnects, work may continue until its
  deadline; the slot is then released.
- Key or caller saturation rejects immediately with 503 and `Retry-After: 1`.
  There is no unbounded admission queue.
- Deadline expiry returns 504; an aborted producer returns 502. Locally generated
  coalescing errors do not claim a completed upstream route.
- Oversized bodies, including bodies without Content-Length, and truncated
  upstream bodies return 502. Body limits are checked during collection before
  inserting the response into the cache. Raw bytes are preserved without lossy
  text expansion.
- Upstream HTTP failures are shared with the current callers but not cached by
  this feature. A later request can create a new flight.
- Existing reactive failover remains one logical execution with potentially two
  provider attempts. Actual fallback model/route headers are retained.
  Participating reactive-fallback results are shared with the current flight,
  then excluded from the original primary cache namespace. This prevents a
  recovered primary from appearing to serve a cached fallback model. Ordinary
  opt-in model-routing cache behavior is unchanged.

The limits bound registry entries, participants, producer lifetimes and shared
response bodies. They do not bound all server memory, cache memory, inbound
connections or OS buffers. Async deadlines require cooperative task scheduling.
After an ambiguous network failure, a provider may still have performed or
charged for work; this proxy cannot prove otherwise.

Streaming requests bypass coalescing. Sharing a live SSE stream would require
different slow-consumer, cancellation and backpressure semantics; buffering it
would change first-token latency. No-store, tools, nondeterministic requests and
cache-off mode also bypass it. The existing interrupted-SSE behavior remains.

## Reproduce the evidence

```text
cargo build --locked
python -m unittest test_coalescing_port_probe
python test_coalescing.py --suite --output docs/benchmarks/coalescing-on.json
python test_coalescing.py --coalescing off --output docs/benchmarks/coalescing-off.json
```

The harness uses Python's standard library, a counted local threaded HTTP server,
100 concurrent clients and an explicitly artificial 250 ms upstream delay. It
starts and stops its own proxy process. Port 8080 must be free; it never kills a
different process. Run the cases serially because the proxy uses that fixed port.
The port preflight permits Unix TIME_WAIT from a stopped fixture but rejects an
existing live listener; its regression covers both cases on Linux. Windows
retains the conservative bind check without SO_REUSEADDR.
When using an alternate Cargo target directory, set `STACK_INTERCEPT_TEST_BIN` to
the binary. The JSON report records OS/Python/core count, debug profile, successful
responses, upstream executions, shared-response headers and p50/p95 latency.

The scenarios exercise initiating-caller disconnect, all-caller abandonment,
producer panic/deadline cleanup, waiter/key overload and recovery, credential and
tenant isolation with a warm cache, different payloads, routing opt-outs, shared
upstream errors, fallback metadata, announced/unannounced oversized bodies,
truncation, raw-byte preservation, bypass behavior and interrupted SSE.

These tests are repeatable regression evidence, not exhaustive model checking,
real-provider compatibility, a production throughput benchmark or proof of
customer adoption. No API keys, model weights or paid services are required.

The [seeded registry model harness](coalescing-model-checks.md) additionally
compares controlled cancellation, overload, completion and timeout schedules
against an independent reference model. It complements the HTTP suite; it does
not expand its evidence into exhaustive scheduling or formal verification.

## Trade-offs and alternatives

Holding a mutex throughout the upstream call would serialize unrelated keys.
Attaching the producer to the first request would make a disconnected initiator
an accidental cancellation authority. Keeping completed flights indefinitely
would duplicate the existing cache and retain failures. A distributed coordinator
would introduce a separate deployment and failure model. The implementation uses
short map locks, detached deadline-bounded producers and per-flight retained
results, leaving completed-response caching to the existing cache.

This is independent, AI-assisted engineering with local automated verification.
It is not claimed client delivery, production employment or a verified reduction
in real provider spending.

## Recorded local comparison

The final matched debug-binary runs used Windows 11, Python 3.12.10 and 16 logical CPUs, 100 clients and a 250 ms artificial upstream delay. Each row is one local burst, not a statistical production benchmark.

| Mode | Successful responses | Upstream calls | Shared callers | p50 ms | p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| off | 100 | 100 | 0 | 289.489 | 303.407 |
| on | 100 | 1 | 99 | 271.468 | 277.063 |

Raw records: [off](benchmarks/coalescing-off.json), [on](benchmarks/coalescing-on.json). The counted execution reduction is the demonstrated result. These runs do not establish a general latency improvement, throughput ceiling or monetary saving.
