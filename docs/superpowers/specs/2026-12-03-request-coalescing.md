# Bounded request coalescing

## Goal and compatibility

Build a defensible concurrency feature for the existing proxy: 100 simultaneous identical cache-eligible JSON requests in one process share one in-flight upstream execution. Preserve route/failover behavior and avoid coupling the work to any single HTTP caller's lifetime. No paid APIs, model downloads, distributed/exactly-once claims or fabricated benchmark results.

Coalescing is opt-in. Only non-streaming requests eligible for exact caching participate while caching is enabled. Streaming, tools, nondeterministic requests and no-store requests keep the current path. Streaming fan-out is deliberately excluded because buffering it would change first-token latency, cancellation and backpressure semantics. Existing streaming interruption tests remain required, with new tests proving bypass.

## Concurrency contract

- A registry protected only during short synchronous admission/publication operations maps an isolated key to a Tokio watch channel containing one shared result.
- The key includes canonical request JSON, authorization credential fingerprint, configured tenant header, and routing/cache opt-out headers. Raw credentials must never be logged or persisted in registry keys. When coalescing is enabled, cache namespaces also include credential identity to prevent a cache hit defeating coalescer isolation.
- A detached, deadline-bounded producer owns the upstream operation. Cancelling the first caller or any follower does not cancel work needed by remaining callers. If every caller leaves, the producer may complete until its deadline, then releases the slot.
- A producer guard publishes failure and removes its entry on panic/abort. Completion and failure release capacity; followers cannot miss a notification or remain parked on a removed entry.
- Default limits: 64 active distinct keys, 128 callers per key, 30-second producer deadline and 2MiB shared response bodies. Limits must be positive. Admission overflow returns503; deadline expiry504; an oversized or unreadable response502. No automatic retry is introduced by registry errors.
- The shared response uses reference-counted bytes and preserves status and route headers. A response-size limit must be enforced while reading the upstream body, before caching, rather than only after an unlimited buffer has already been allocated.
- Limits bound coalescer state/producers/shared bodies; they do not claim to bound all server memory, existing cache memory or all inbound connections.
- Failures are shared only with current participants, never permanently memoized. The next request can retry as a new flight. Existing configured one-hop failover remains one logical execution, possibly two provider attempts.

## Proof required

Deterministic module tests:100 callers/one producer; cancellation of initiating caller with surviving followers; producer failure and panic cleanup; timeout cleanup; distinct-key and waiter admission limits; capacity reuse; completion/admission races. Real HTTP tests:100 simultaneous requests/one counted local upstream call; distinct tenant/credential/payload/control keys; shared HTTP failure plus recovery; held upstream and saturation; cancellation; truncated/oversized response; cache/off/no-store/streaming bypass; failover metadata. Existing formatting, strict Clippy, Rust and three Python integration suites must pass.

A reproducible local harness reports actual upstream call counts and p50/p95 response latency for coalescing off/on, input/hardware/run conditions and limitations. Report local observations only. Add a concise architecture and failure-case case study, not a claim of live users, provider savings or production readiness.
