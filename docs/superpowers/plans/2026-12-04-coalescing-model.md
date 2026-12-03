# Coalescer Model Checks Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans inline, then one fresh whole-change reviewer. Steps use checkbox syntax for tracking.

**Goal:** Check real coalescer behavior against an independent state model with seeded, replayable failure schedules.

**Architecture:** Test-only reference maps predict lifecycle and results. A controlled driver polls actual run futures and advances a paused Tokio clock; JSON traces preserve failing command prefixes.

**Tech Stack:** Existing Rust, Tokio, serde/serde_json; development-only tokio/test-util.

**Spec:** docs/superpowers/specs/2026-12-04-coalescing-model.md

## Global Constraints

- 64 seeds, 256 generated commands each; one fixed boundary trace.
- No new third-party packages, production API hooks, paid APIs or model weights.
- Controlled schedules are sampled evidence, not formal/distributed correctness.
- Retain existing HTTP coverage for identity derivation and body bounds.

## Review Focus

- Last-caller cancellation must leave the producer active until its deadline.
- Old completed callers must not affect admission of a later flight for that key.
- Overloaded requests must not start their factories.
- A failed-value completion must not poison the next flight.
- Replay parsing, time advances and failure artifacts must remain bounded and usable.

## Task 1: model and controlled driver

Files: Cargo.toml; src/coalescing.rs (test-module declaration and test-only closure cleanup); new src/coalescing/model_tests.rs.

Interfaces: `Trace`/`Event` JSON; `run_trace(&Trace)` returns observed statistics or a mismatch with command index. The oracle uses no production registry helpers.

- [x] Add fixed boundary trace and seeded model runner against actual run futures.
- [x] Add bounded replay/seed input and failure-prefix artifacts.
- [x] Observe harness rejection of deliberate admission/key-isolation mutants; restore them.
- [x] Run all library tests, formatting and strict Clippy; commit only restored source.

## Task 2: reproducible evidence and integration

Files: docs/coalescing-model-checks.md; docs/benchmarks/coalescing-model-regression.json; .env.example; README.md; docs/request-coalescing.md; .github/workflows/ci.yml (lint test targets too).

- [ ] Document replay commands, coverage, dependency choice and sampling limits.
- [ ] Verify checked-in trace replay, explicit seed replay and repeatability.
- [ ] Run Rust suite and applicable existing HTTP harness; record results.
- [ ] One independent review; fix important findings with regressions, commit and push existing draft PR.

## Execution ledger

- Base63dde3d; existing isolated feat/request-coalescing worktree verified clean.
- Baseline:12 library tests PASS. Existing full CI61 previously completed SUCCESS.
- User delegated technical choices and execution; no additional design/plan approval round requested.
- Task1: default64seeds/16384commands PASS; both deliberate mutants failed and were restored. Full16library+40binary tests PASS; strict all-target Clippy and formatting PASS. Explicit seed7 repeated with equal outcomes; fixed and both saved mutant prefixes replay PASS. Empty exported controls first failed, then selected defaults after the fix. DriftGuard exact PR-mode PASS after declaring optional empty environment keys.
