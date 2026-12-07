# StackIntercept

[![CI](https://github.com/sidsri14/stack-intercept/actions/workflows/ci.yml/badge.svg)](https://github.com/sidsri14/stack-intercept/actions/workflows/ci.yml)
[![DriftGuard CI](https://img.shields.io/badge/CI-DriftGuard%20Protected-blue?logo=github)](https://github.com/marketplace/actions/driftguard-ci-guard)
[![GitHub Release](https://img.shields.io/github/v/release/sidsri14/stack-intercept?logo=github)](https://github.com/sidsri14/stack-intercept/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)

**LLM API proxy in Rust: single-hop upstream failover, in-memory SHA-256 exact deduplication, and Prometheus observability.** Sits between your app and an LLM provider. Deduplicates identical requests locally, fails over to a fallback provider on 429 rate limits and 5xx upstream degradation, and optionally routes eligible prompts to an alternative model.

```
Your App  →  StackIntercept (:8080)  →  LLM Provider (DeepSeek, OpenAI, etc.)
                    │
                    ├─ Exact cache (default) — identical requests, local replay
                    ├─ Semantic cache (opt-in) — similar prompts, same context → hit
                    └─ Failover (on by default) — re-dispatch on 429/5xx; model routing (opt-in)
```

## Why

Providers throttle and degrade; LLM API costs add up fast. StackIntercept sits between your app and its LLM provider and absorbs both:

- **Transparent failover**: When the primary upstream returns a 429 rate limit or 5xx degradation, the request is re-dispatched once to the configured fallback endpoint. On by default, a no-op until a fallback API key is configured.
- **Exact deduplication**: Repeat a request verbatim → get the cached response from memory with no upstream API call.
- **Semantic cache**: Ask "How do I delete a file in Python?" then "How do I remove a file?" — second hits cache if the conversation context matches.
- **Model routing**: With model rewriting enabled, eligible `gpt-4o` requests can be sent to `deepseek-chat`. Routing decisions are reported in response headers.

### Feature Reality Matrix

What StackIntercept implements — and what it deliberately does not:

| Status | Capability | Detail |
|---|---|---|
| [x] | Transparent single-hop failover | On 429 / 5xx, re-dispatch to the configured fallback endpoint. One retry, transparent route headers. |
| [x] | In-memory exact-match caching | SHA-256 over normalized (recursively key-sorted) JSON; local replay, no upstream call. |
| [x] | Bounded request coalescing (opt-in) | Eligible concurrent JSON requests share one process-local upstream execution; caller cancellation is independent. |
| [x] | First-class deterministic mode | `STACK_INTERCEPT_CACHE_MODE=exact` — zero neural model footprint. |
| [x] | Tenant-labeled Prometheus metrics | `/admin/metrics/prometheus`. |
| [ ] | Neural semantic caching | Available via Candle BGE (opt-in), off by default in exact mode. |
| [ ] | Tenant rate-limiting / spend caps | Omitted — YAGNI; handled downstream or via edge WAF. |

## Quickstart

### One-line Docker run

The image is published to GitHub Container Registry on each tagged release:

```bash
docker run -d --name stack-intercept -p 8080:8080 \
  ghcr.io/sidsri14/stack-intercept:latest
```

Point your SDK at `http://127.0.0.1:8080/v1` — requests pass through with your
existing provider key in the `Authorization` header (nothing to set server-side).
For a fuller local setup with admin routes and metrics, use the Compose quickstart below.

### Docker quickstart

```bash
docker compose up --build

curl http://127.0.0.1:8080/admin/config \
  -H "x-admin-key: dev-test-key"

curl http://127.0.0.1:8080/admin/metrics/prometheus \
  -H "x-admin-key: dev-test-key"
```

The bundled Compose file is development-oriented. For real deployments, set your provider keys through your secret manager or `.env`, change `STACK_INTERCEPT_ADMIN_KEY`, and keep the proxy behind TLS/private networking.

The default image is exact-cache-only and does **not** download embedding model
weights. For the opt-in semantic mode, use the weight-fetch or mounted-volume
paths in [Semantic mode](#semantic-mode-opt-in).

### Staging trial package

For a safe exact-cache-only staging trial:

```bash
export OPENAI_API_KEY="sk-your-key"
export STACK_INTERCEPT_ADMIN_KEY="replace-this"
docker compose -f docker-compose.trial.yml up --build
```

Then point one worker or local script at `http://127.0.0.1:8080/v1`.

**Enterprise staging trials:** direct contact — <sidsri1502@gmail.com>.

Trial docs:
- [Trial runbook](docs/trial-runbook.md)
- [Security notes](docs/security.md)
- [OpenAI Python example](examples/openai-python)
- [OpenAI Node example](examples/openai-node)

For a provider-free, local verification of caching, routing headers, and mock upstream behavior, run:

```bash
cargo build
python test_demo.py
```

### Local Rust quickstart

#### 1. Set your API key

```bash
export DEEPSEEK_API_KEY="sk-your-key-here"
```

#### 2. Start the proxy

```bash
cargo run
```

```
StackIntercept online at http://127.0.0.1:8080
```

#### 3. Point your app at it

```python
from openai import OpenAI
client = OpenAI(base_url="http://127.0.0.1:8080", api_key="sk-your-key")
```

#### 4. See it work

```bash
# First request — cache miss, forwards to provider
# Second request — cache hit, local replay
python test_mock_upstream.py    # 64 checks, no API key needed
python test_routing.py          # 60 checks, no API key needed
```

### Concurrent-request reliability

Set `STACK_INTERCEPT_COALESCE_REQUESTS=true` to share simultaneous identical,
cache-eligible non-streaming requests. The default is off. The registry isolates
credentials, tenants, payloads and routing/cache opt-outs; bounds active keys,
callers and response bodies; and releases capacity after failure or timeout.
Streaming remains raw passthrough. This is process-local coalescing, not a
distributed or provider-side exactly-once guarantee.

See [design, failure cases and local measurements](docs/request-coalescing.md).
The provider-free regression is `python test_coalescing.py --suite` after building.
The [seeded state-model checks](docs/coalescing-model-checks.md) compare the real
registry with an independent lifecycle model and save replayable failure traces.

## Download

Pre-built binaries for Linux and Windows on the [Releases page](https://github.com/sidsri14/stack-intercept/releases).

```bash
# Linux x86_64
curl -LO https://github.com/sidsri14/stack-intercept/releases/download/v0.3.0/stack-intercept-v0.3.0-x86_64-unknown-linux-gnu.tar.gz
tar xzf stack-intercept-v0.3.0-x86_64-unknown-linux-gnu.tar.gz
cd stack-intercept

# Windows x86_64
curl -LO https://github.com/sidsri14/stack-intercept/releases/download/v0.3.0/stack-intercept-v0.3.0-x86_64-pc-windows-msvc.zip
# Or download the .zip from the Releases page and extract
```

## How it works

### Caching (always on, default: exact)

Every response is cached by its SHA256 hash of the full request payload, provider, and tenant. Repeat a request verbatim and StackIntercept replays the cached response locally. No API call made.

```bash
# First request: cache miss → provider → stored
curl http://127.0.0.1:8080/v1/chat/completions \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer $DEEPSEEK_API_KEY" \
  -d '{"model":"deepseek-chat","messages":[{"role":"user","content":"Hello"}],"temperature":0}'
# Response: x-stack-intercept: miss

# Same request again: cache hit → local replay
# Response: x-stack-intercept: hit
```

Cache rules:
- Only caches when `temperature=0` (deterministic output)
- Ignores requests with `tools`, `response_format`, or `cache_control: no_store`
- Tenant-isolated via `STACK_INTERCEPT_TENANT_ID_HEADER`
- TTL: 1 hour, oldest-entry eviction up to 20,000 entries
- Non-2xx responses are never cached

### Semantic mode (opt-in)

Enable with `STACK_INTERCEPT_CACHE_MODE=semantic`. Uses local BGE-small-en-v1.5 embeddings (384-dim, CPU, ~133 MB model) to find semantically similar prompts within the same conversation context.

```bash
# Fetch weights once (133 MB), then start in semantic mode
make fetch-weights
STACK_INTERCEPT_CACHE_MODE=semantic cargo run
```

Weights are **not** baked into the Docker image. Either mount a volume with the weights, or set `ALLOW_MODEL_DOWNLOAD=true` so the proxy downloads them into `STACK_INTERCEPT_MODEL_DIR` on first startup:

```bash
docker run -d --name stack-intercept -p 8080:8080 \
  -e STACK_INTERCEPT_CACHE_MODE=semantic \
  -e ALLOW_MODEL_DOWNLOAD=true \
  ghcr.io/sidsri14/stack-intercept:latest
```

If weights are missing and the opt-in is not set, startup fails fast with instructions (`make fetch-weights`, mount a model volume, or set `ALLOW_MODEL_DOWNLOAD=true`).

Safety design:
- Context key hashes everything **except** the last user message (system prompt, conversation history, model, tenant, tools schema)
- Semantic scan only runs within matching context buckets and uses a capped per-bucket linear scan with an AVX-accelerated dot-product path on supported x86_64 CPUs.
- Similarity threshold: 0.93 cosine

### Model routing (opt-in)

Enable with `STACK_INTERCEPT_ALLOW_MODEL_REWRITE=true`. When your app sends `gpt-4o` for a simple prompt, StackIntercept can route it to `deepseek-chat` instead. This changes the model serving the request; cost, latency, and output quality depend on the providers and workload.

```bash
export STACK_INTERCEPT_ALLOW_MODEL_REWRITE=true
export STACK_INTERCEPT_FALLBACK_URL=https://api.deepseek.com
export STACK_INTERCEPT_FALLBACK_API_KEY=sk-deepseek-fallback-key
cargo run
```

**Safety by default:**
- Routing is **opt-in** (default: off). No surprise model switches.
- Blocked for: tools, structured output, temperature > 0, multimodal content, explicit model requirements ("do not switch models", "must use gpt-4")
- High-reasoning prompts stay on the original model: cryptography, legal analysis, security review, race conditions, distributed systems, financial models, and 30+ other keyword categories
- Per-request opt-out via `x-stack-intercept-no-route: true` header
- If no fallback API key is configured, routing is forced to passthrough (no auth leakage)
- Cache keys include routing namespace — routed and passthrough responses never share a cache slot

### Reactive failover (on by default)

If the primary upstream request fails with a transport error or one of the configured status codes, StackIntercept retries once against `STACK_INTERCEPT_FALLBACK_URL` using `STACK_INTERCEPT_FALLBACK_API_KEY`. On by default; disable with `STACK_INTERCEPT_REACTIVE_FAILOVER=false`.

```bash
export STACK_INTERCEPT_UPSTREAM_URL=https://api.openai.com
export STACK_INTERCEPT_FALLBACK_URL=https://api.deepseek.com
export STACK_INTERCEPT_FALLBACK_API_KEY=sk-deepseek-fallback-key
export STACK_INTERCEPT_FAILOVER_MODEL=deepseek-chat
cargo run
```

Failover handles 429 rate limits and 5xx upstream degradation by re-dispatching to the configured fallback endpoint. Upstream payloads must be compatible with both models if routing across different provider APIs.

Failover is intentionally conservative:
- No-op until a fallback API key is configured.
- Retries once; it is not a provider pool, load balancer, or circuit breaker.
- Does not rewrite streaming chunks; route headers report the actual route/model.

**Transparent headers on every response:**

| Header | Example | Meaning |
|---|---|---|
| `x-stack-intercept` | `hit`, `miss`, `error` | Cache status |
| `x-stack-intercept-route` | `passthrough`, `fallback` | Where the request went |
| `x-stack-intercept-original-model` | `gpt-4o` | What the client asked for |
| `x-stack-intercept-routed-model` | `deepseek-chat` | What actually served it |

## Configuration

| Env Var | Default | Description |
|---|---|---|
| `STACK_INTERCEPT_UPSTREAM_URL` | `https://api.deepseek.com` | Primary LLM provider |
| `STACK_INTERCEPT_CACHE_MODE` | `exact` | `off`, `exact`, or `semantic` |
| `STACK_INTERCEPT_MODEL_DIR` | `./model` | Path to BGE model files (semantic mode) |
| `ALLOW_MODEL_DOWNLOAD` | `false` | Download missing BGE weights on startup (semantic mode) |
| `STACK_INTERCEPT_TENANT_ID_HEADER` | (none) | HTTP header for tenant cache isolation |
| `STACK_INTERCEPT_ALLOW_MODEL_REWRITE` | `false` | Enable model routing (opt-in) |
| `STACK_INTERCEPT_FALLBACK_URL` | `https://api.deepseek.com` | Fallback provider for routed requests |
| `STACK_INTERCEPT_FALLBACK_API_KEY` | (from `DEEPSEEK_API_KEY`) | API key for fallback provider |
| `STACK_INTERCEPT_ADMIN_KEY` | (none) | Admin API auth key (required on remote) |
| `STACK_INTERCEPT_EXACT_MAX_ENTRIES` | `20000` | Max exact cache entries |
| `STACK_INTERCEPT_EXACT_TTL_SECS` | `3600` | Exact cache TTL (seconds) |
| `STACK_INTERCEPT_SEMANTIC_MAX_ITEMS` | `10000` | Max semantic cache items |
| `STACK_INTERCEPT_SEMANTIC_TTL_SECS` | `3600` | Semantic cache TTL (seconds) |
| `STACK_INTERCEPT_CACHE_PATH` | (none) | File path for disk persistence |
| `STACK_INTERCEPT_DISABLE_PERSISTENCE` | `false` | Skip disk I/O for cache snapshots |
| `STACK_INTERCEPT_REACTIVE_FAILOVER` | `true` | Re-dispatch 429/5xx failures to the fallback provider |
| `STACK_INTERCEPT_FAILOVER_MODEL` | (none) | Optional model rewrite for reactive failover |
| `STACK_INTERCEPT_FAILOVER_STATUS_CODES` | `429,500,502,503,504` | Comma-separated upstream statuses that trigger failover |

### TOML config file

All env vars can also be set via `stack-intercept.toml` in the working directory. The loading order is:

```
hardcoded defaults → stack-intercept.toml → env vars
```

Env vars always win. Explicit path via `STACK_INTERCEPT_CONFIG=./path/to/config.toml`.

```toml
cache_mode = "exact"
upstream_url = "https://api.deepseek.com"
exact_max_entries = 20000
exact_ttl_secs = 3600
cache_path = "cache.bin"
```

Missing config file is silent (defaults apply). Invalid TOML or unknown keys fail at startup.

## Admin API

All admin routes live under `/admin/`. Local-only by default; require `x-admin-key` header when bound to a remote address.

| Route | Method | Description |
|---|---|---|
| `/admin/metrics` | GET | Hit/miss counters, uptime, routing stats |
| `/admin/metrics/prometheus` | GET | Prometheus text-format counters |
| `/admin/cache` | GET | Cache summary (entries, limits, TTL) |
| `/admin/cache` | DELETE | Flush all caches, write empty snapshot |
| `/admin/cache/exact/:key` | DELETE | Evict single exact cache entry |
| `/admin/cache/semantic/:context_key` | DELETE | Evict single semantic bucket |
| `/admin/config` | GET | Runtime config (secrets masked, doubles as health check) |

```bash
# Metrics (loopback: no auth needed)
curl http://127.0.0.1:8080/admin/metrics

# Prometheus format
curl http://127.0.0.1:8080/admin/metrics/prometheus

# Cache summary
curl http://127.0.0.1:8080/admin/cache

# Flush all caches
curl -X DELETE http://127.0.0.1:8080/admin/cache
```

## Architecture

![StackIntercept architecture](docs/architecture.svg)

```
                    ┌──────────────────────┐
                    │   Client App          │
                    │  (OpenAI SDK)         │
                    └──────┬───────────────┘
                           │ POST /v1/chat/completions
                    ┌──────▼───────────────┐
                    │  StackIntercept       │
                    │                       │
                    │  1. Evaluate routing  │  ← opt-in, runs before cache
                    │  2. Exact cache check │  ← O(1) SHA256 lookup
                    │  3. Semantic scan     │  ← capped context bucket + optimized dot product
                    │  4. Forward to LLM    │  ← original or routed provider
                    │  5. Cache response    │  ← on success
                    │  6. Return + headers  │  ← transparent routing info
                    └──────┬───────────────┘
                           │
              ┌────────────┼────────────┐
              │            │            │
     ┌────────▼───┐ ┌─────▼─────┐ ┌────▼──────┐
     │  Upstream  │ │ Fallback  │ │  Cache    │
     │  Provider  │ │ Provider  │ │ (in-mem)  │
     │(DeepSeek,  │ │(DeepSeek, │ │           │
     │ OpenAI,    │ │ Together, │ │ Exact:    │
     │ etc.)      │ │ etc.)     │ │ HashMap   │
     └────────────┘ └───────────┘ │           │
                                  │ Semantic: │
                                  │ HashMap   │
                                  │ + Cosine  │
                                  └───────────┘
```

For self-hosted production setup, see [docs/deployment.md](docs/deployment.md).

For implementation details and safety boundaries, see [docs/design.md](docs/design.md).

For local benchmark output and reproduction steps, see [docs/benchmarks.md](docs/benchmarks.md).

## Build & Run

```bash
# Prerequisites
# - Rust toolchain (stable)
# - For semantic mode only: 133 MB model weights
./download_model.sh

# Build
cargo build --release

# Run
cargo run

# Test (no API key, no model weights needed)
python test_mock_upstream.py    # 64 checks — exact cache, streaming, tenant isolation, admin API
python test_routing.py          # 60 checks — routing safety, headers, auth, fallback key
python test_persistence_eviction_sse.py  # 24 checks — persistence, eviction, SSE errors
python test_failover.py         # 10 checks — reactive failover and model rewrite
```

> **Reproducibility proof:** `test_routing.py` (60 checks) and `test_failover.py` (10 checks) run entirely against local mock upstreams — no API key, no model weights. They exercise the routing safety boundaries and the failover path (429/5xx → fallback re-dispatch) end-to-end, so the behavior described above is verifiable in a CI run, not just on a live provider.

## Demo

```bash
# 60-second demo — routing, caching, headers visible
python test_demo.py
```

## Benchmark

```bash
# Latency comparison across cache modes
python benchmark.py
```

## What it's not

- Not a load balancer. No round-robin, health checks, circuit breaking, or provider pool. Reactive failover is a single retry path, enabled by default and inactive until a fallback API key is configured.
- Not an API gateway. No rate limiting, key management, or user auth.
- Not a single-binary deployment for semantic mode (requires model weights).
- Not a streaming-aware semantic cache (SSE responses are cached but not semantically deduplicated in streaming).

## License

MIT

---

## Services & Commercial Kits

- **Contract Engineering ($60/hr)** — Rust proxies, Solana infrastructure, and LLM gateway reliability: [Upwork Profile](https://www.upwork.com/freelancers/~01f93f1a56b9ef1b8d)
- **Portfolio, Articles & Starter Kits**: [sidsri14.github.io](https://sidsri14.github.io/)
- **Direct Contact**: `sidsri1502@gmail.com`

## Paid services (fixed scope)

Bounded software services via no-signup Contra checkout: multi-repo CI reliability sprint (up to 5 repos, USD5,000 for one agreed milestone), checkout-link consistency gate (USD100), token-2022 CI/fee-math repair (USD150), BullMQ token-budget retrofit (USD300), one bounded OSS issue plus regression PR (USD75), and web3 starter CI harness (USD150).

All offers: https://sidsri14.github.io/implementation-packages.html | Request work (no signup): https://sidsri14.github.io/request-work.html

Proof: 25 merged upstream PRs / 30 total merged GitHub PRs; 201 passing tests across 15 owned repos. Independent AI-assisted work based in Lucknow, India. Advertised offers only, not received income; scope and written terms are agreed before any work starts.
