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

- [x] Document replay commands, coverage, dependency choice and sampling limits.
- [x] Verify checked-in trace replay, explicit seed replay and repeatability.
- [x] Run Rust suite and applicable existing HTTP harness; record results.
- [x] One independent review; fix important findings with regressions, commit and push existing draft PR.

## Execution ledger

- Base63dde3d; existing isolated feat/request-coalescing worktree verified clean.
- Baseline:12 library tests PASS. Existing full CI61 previously completed SUCCESS.
- User delegated technical choices and execution; no additional design/plan approval round requested.
- Task1: default64seeds/16384commands PASS; both deliberate mutants failed and were restored. Full16library+40binary tests PASS; strict all-target Clippy and formatting PASS. Explicit seed7 repeated with equal outcomes; fixed and both saved mutant prefixes replay PASS. Empty exported controls first failed, then selected defaults after the fix. DriftGuard exact PR-mode PASS after declaring optional empty environment keys.

- Final review:0Critical/2Important/0Minor. Reproduced that the previous harness passed old-caller/current-slot and detached-producer mutants. Added held-caller scheduling and gate-receiver lifetime checks; each new directed regression rejected its mutant. Restored production source,58Rust tests PASS; default64seed counts unchanged; all four saved mutant prefixes replay PASS. No new production defect claimed. Strict all-target Clippy, format and exact PR-mode DriftGuard PASS.
- Final: Ruling: arbitrary executor wake delivery/interleavings remain outside manual-poll samples ? retain existing multi-thread tests and document the boundary ? cost: executor-specific wake bugs may escape this harness.
- Final: Ruling: HTTP identity derivation, provider-side cancellation and distributed guarantees remain separate ? HTTP tests cover their own contracts; no remote-side-effect proof is claimed ? cost: registry schedules do not establish network/provider correctness.
