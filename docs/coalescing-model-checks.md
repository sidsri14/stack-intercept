# Checking coalescer lifecycles with seeded schedules

The HTTP regression demonstrates one particular concurrent burst. The model
harness asks a different question: does the real registry continue to match its
contract as callers arrive, leave, fail, overload capacity and reach deadlines?

The approach was inspired by Resonate's [independent protocol specification and
trace checking](https://github.com/resonatehq/resonate/tree/main/spec). This is
independent, AI-assisted test code, not a port of that specification or its proofs.

## Two implementations of the contract

The reference model uses ordinary ordered maps and sets. It tracks virtual time,
active keys, per-flight callers, expected results and producer IDs. It does not
use the production registry's locking, channels, atomics or admission helpers.

The driver calls the real `Coalescer::run`. Caller futures are manually polled;
factories wait on controlled channels; the single-thread Tokio clock is paused.
Each command is followed by a bounded scheduler drain and a comparison of:

- Exact caller outcomes: success, failed value, overload or timeout, including
  the producer ID and whether the caller joined an existing flight.
- Active keys and caller counts, including zero-caller flights that still own
  producer capacity.
- Every factory start: rejected and joining callers must not start factories.
- Producer-future lifetime: a gate's receiver stays alive after its last caller
  leaves and closes at the producer deadline, before cleanup drops its sender.

Commands can start a caller, hold or resume its polling, cancel one, finish a
producer with a successful or failed value, or advance virtual time.
Holding a caller postpones its result consumption without cancelling its work.
Caller/producer IDs are assigned in start
order, including rejected starts. Finishing an already-ended or never-started
producer is a no-op. An implicit final deadline advance checks eventual cleanup.

The fixed boundary trace exercises caller saturation, cancellation and slot reuse,
key saturation, successful sharing, failed values, a later flight and complete
caller abandonment. The seeded test uses SplitMix64 and 64 seeds with 256 commands
each. Keys are eight synthetic labels with similar tenant/credential/payload
components; this tests opaque-key separation, not HTTP identity derivation.
Two directed tests additionally hold a completed caller across same-key reuse
(then poll or drop it), and verify that a deadline drops an abandoned producer's
actual gated future. Random schedules do not currently generate hold/poll events.

## Run and replay

The standard `cargo test` runs these checks on both CI platforms. To show the
schedule summary:

```text
cargo test --locked --lib model_tests -- --nocapture
```

Replay a seed in PowerShell:

```powershell
$env:STACK_INTERCEPT_MODEL_SEED = "7"
cargo test --locked --lib seeded_schedules_match_reference_model -- --nocapture
Remove-Item Env:\STACK_INTERCEPT_MODEL_SEED
```

Replay the checked-in boundary trace, or a saved failure:

```powershell
$env:STACK_INTERCEPT_MODEL_TRACE = "docs/benchmarks/coalescing-model-regression.json"
cargo test --locked --lib seeded_schedules_match_reference_model -- --nocapture
Remove-Item Env:\STACK_INTERCEPT_MODEL_TRACE
```

For Bash, prefix the Cargo command with `STACK_INTERCEPT_MODEL_SEED=7` or
`STACK_INTERCEPT_MODEL_TRACE=path/to/trace.json`. Choose one override at a time.
Leave both unset for the standard 64 seeds.
Empty exported values also select the defaults. CI runs strict Clippy across
all targets, including these test modules.

On mismatch, the runner reports the seed, command index, expected and actual
state, and saves the executed command prefix to
`target/coalescing-model-failure-<seed>.json` relative to the checkout. The JSON
is also printed, so it remains recoverable if the artifact cannot be written.
The final drain is implicit in every replay and is not duplicated in the prefix.

The versioned JSON contains limits, seed and commands, with no credentials or
provider traffic. Replay input is limited to 1 MiB, 10,000 explicit commands,
eight keys, 64 callers per key, a 1,000-tick producer timeout and 1,000 ticks per
explicit time advance. One tick is one virtual millisecond. Unknown fields and
unsupported versions are rejected. The seed recreates a generated schedule;
the saved JSON is the durable record if the generator later changes.

## Observed evidence

The initial default run executed 16,384 generated commands plus final drains:

| Model event | Count |
| --- | ---: |
| Producer starts | 2,244 |
| Joined callers | 2,052 |
| Overload rejections | 3,945 |
| Pending-caller cancellations | 767 |
| Successful producer completions | 268 |
| Failed-value completions | 268 |
| Producer deadline expirations | 1,708 |

These counts describe synthetic schedules. They are not network throughput or
failure rates. A separate fixed trace and replay-validation tests also run.

To check sensitivity, two temporary mutations were tried against the actual
coalescer: bypass its caller limit, and collapse all request keys. The fixed trace
failed on the expected outcome/registry mismatch in each case. Each mutation was
restored byte-for-byte and the library suite passed again. Those deliberate
faults are not reported as newly discovered product bugs and are not committed.

One independent review identified two missing observations. The previous harness
passed temporary faults that decremented the current flight when an old caller
dropped, or detached a producer beyond its timeout. The new held-caller and
receiver-lifetime checks reject those faults. Both were restored; their saved
failure prefixes also replay against the correct implementation.

## Scope and trade-offs

Paused time makes deadlines fast and reproducible. Controlled channels make
producer completion explicit. The reference model provides a separate account
of the contract rather than deriving expected values from the implementation.

The driver compares after bounded scheduling checkpoints on a controlled executor.
It samples command orderings; it does not enumerate all possible scheduler
interleavings or OS-thread races. A seed passing is evidence about that schedule,
not a proof of correctness. Existing multi-thread tests continue to cover
publication/admission races and producer panic cleanup.

This registry harness does not cover HTTP credential hashing, response-size
limits, TCP behaviour, crash persistence, distributed coordination or external
side effects. Those HTTP contracts retain their [real local HTTP tests](request-coalescing.md).
The only dependency change is enabling the existing Tokio `test-util` feature
for development builds; no production observation API or runtime setting is added.
