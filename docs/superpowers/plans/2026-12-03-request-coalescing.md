# Bounded Request Coalescing Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans to implement this plan task-by-task. One whole-branch review follows verification.

**Goal:** Share concurrent eligible JSON requests safely, with bounded admission and cancellation-independent producers, then publish reproducible local evidence.

**Architecture:** A small generic Tokio watch-channel registry in the library owns per-key shared results and producer cleanup. The HTTP wrapper opts eligible requests into it; the existing handler retains routing/cache logic and gains a bounded upstream-body reader for participating requests.

**Tech Stack:** Existing Rust/Tokio/Axum/reqwest/SHA256 dependencies; Python standard-library local HTTP harness. No additional runtime dependency required.

**Spec:** `docs/superpowers/specs/2026-12-03-request-coalescing.md`

## Global constraints

- Opt-in; non-streaming cache-eligible requests only. Raw SSE passthrough preserved.
- Positive defaults:64 keys,128 callers/key,30seconds,2MiB response.
- No paid upstream calls/model downloads; two Cargo jobs and existing build cache.
- Credential/tenant/control-header isolation, guard-based cleanup, bounded read before cache insertion.
- Do not claim whole-process memory bounds, distributed coalescing or provider exactly-once execution.

## Review focus

- Producer completes before a follower subscribes: no missed result; exercise registry race tests.
- First caller disappears: a surviving HTTP caller still receives the response; test both module and HTTP paths.
- Different credentials with a warm cache: never reuse another credential's response; HTTP isolation test includes subsequent cache hits.
- Malformed/truncated or oversized bodies: fail participants, do not insert partial cache data, allow recovery; HTTP tests.
- Disable/no-store/tools/streaming: preserve current behavior, raw bytes and failure semantics; HTTP bypass tests and existing SSE suite.

## Task1 — establish the regression and bounded registry

Files: add `test_coalescing.py`, `src/coalescing.rs`; update `src/lib.rs`.

- [x] Restore the local build environment and verify unchanged Rust/Python baseline.
- [x] Write and run the real100-concurrent-request regression against the unchanged proxy; record counted upstream executions.
- [x] Add registry tests covering the contract; observe failures before implementation.
- [x] Implement `Coalescer<T>::run(key, factory)` with shared results, bounded admission, producer deadline, waiter guards and abort/panic cleanup; pass tests.
- [x] Commit registry and tests after the meaningful checks pass.

## Task2 — opt-in HTTP integration and configuration

Files: `src/main.rs`, `src/config.rs`, `.env.example`, `stack-intercept.toml` if present, `test_coalescing.py`.

- [x] Write failing config/default/override/positive-limit tests and HTTP isolation/cancellation/failure/overflow tests.
- [x] Add configuration and central eligibility/keying; preserve disabled path exactly.
- [x] Integrate response snapshots, shared error mapping, credential cache scope and bounded upstream body collection before cache insertion.
- [x] Pass100-caller/cancellation/isolation/recovery/bypass tests and existing suites.
- [x] Commit the integrated feature.

## Task3 — reproducible engineering evidence and final review

Files: `docs/request-coalescing.md`, `README.md`, `.github/workflows/ci.yml`, harness result artifact generated locally.

- [x] Wire the local mock concurrency suite into CI and document flags/limits/semantics.
- [x] Run off/on measurements, report real call counts and latency with environment/limitations; retain regression evidence.
- [x] Run `cargo fmt --check`, strict Clippy, Rust tests, build and all four Python suites against the feature binary.
- [x] Review the complete branch, fix blocking findings with regression tests, then commit and prepare the branch for review without merging it into master automatically.

## Execution ledger

- Baseline source:4cb18e5 (only `.worktrees/` ignore rule added to clean master before isolation).
- Windows build helper supplies LIB/PATH without INCLUDE; Windows SDK Include/Lib directories are actually absent. Both initial build attempts stopped in native dependencies before project compilation. Official Microsoft portable SDK headers/x64 libraries are being acquired under D:, with no system installer or spending.
- Ruling: reuse ignored `D:\\stack-intercept\\target` with at most two build jobs; source edits stay in this worktree. Existing Python suites can run from the original checkout against this shared feature binary, since their unchanged harness hardcodes `./target/debug`.

- Baseline verified after portable SDK recovery:38 Rust tests and existing64/60/27HTTP checks passed. No source behavior changed to restore the toolchain.
- RED:100 concurrent real HTTP requests caused100 upstream calls. GREEN:100 successes,1 upstream call,99 shared callers.
- Final checks:52 Rust tests;64mock+60routing+27persistence/SSE checks;15 new HTTP test groups (with subcases); formatting, strict Clippy and DriftGuard passed. Local MSVC linking retains the baseline LNK4098 CRT warning; no warning was suppressed.
- Ruling: opt-in reactive fallback results are shared but not cached under the original primary route. A recovery regression demonstrated the old fallback-body/primary-header mismatch; exclusion fixed it without changing disabled behavior.
- Ruling: response collection preserves raw bytes when participating. An invalid-UTF8 boundary test exposed expansion after a lossy conversion, which is now avoided; disabled behavior stays compatible.
- One independent read-only review of4cb18e5..696058e found no Critical and one Important issue: raw/empty/absent tenant values collapsed in warm-cache namespaces. The HTTP regression failed on empty/0x80/0x81 values, then passed after length-framed raw identity scoping was applied to both exact/semantic namespaces. Minor punctuation and baseline-metadata findings were also corrected. No second reviewer dispatched.
- Review declined production throughput/savings, distributed guarantees, business-history claims and unrelated existing semantic/SSE behavior. Those claims are not made by this feature. Semantic model inference was not run; no model weights or real-provider calls were used.
- Evidence logs: D:/stack-intercept/target/coalescing-verification/. Case study and matched off/on JSON live in docs/. Source remains on feat/request-coalescing, not merged into master.

- First remote CI run47176845140 passed formatting/Clippy but exposed pre-existing first-PR workflow setup: shallow checkout omitted origin/master, and the optional sticky-comment step lacked write permission. DriftGuard checkout now fetches full history; comment-pr is false, retaining fail-on-violation validation with no additional token permission. The exact PR-mode local command check --markdown --since origin/master --env-scope all passes.
- Remote run47177451313 passed both platform builds, DriftGuard and the existing Linux HTTP suites, then exposed a new harness defect: a plain bind preflight treated a stopped fixture's Unix TIME_WAIT sockets as a live server. Reproduced on local Linux before fixing the preflight with Unix-only SO_REUSEADDR (never SO_REUSEPORT; Windows keeps the conservative check). Two harness regressions verify TIME_WAIT reuse and rejection of a live listener; both pass on Linux, with the Unix-specific case explicitly skipped on Windows. No Rust source or product behavior changed for this correction.
