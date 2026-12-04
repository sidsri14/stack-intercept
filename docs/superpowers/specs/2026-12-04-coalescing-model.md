# Seeded coalescer model checks

The approved repository study recommended learning failure-testing techniques
from Resonate and applying them to the existing StackIntercept coalescer. This
change adds verification, not a new gateway or a new runtime feature.

Use a test-only, independent state model with plain ordered maps/sets. Drive the
real `Coalescer::run` using manually polled callers, gated producer results and
Tokio's paused clock. Commands start/cancel callers, complete producers with a
successful or failed value, and advance virtual time. Compare admission,
returned producer identity/value/shared status, active keys, caller counts and
producer starts after each command. Detached producers remain active when their
last caller leaves, until completion or deadline.
Directed schedules can hold a caller unpolled across same-key reuse, then poll
or drop it. Observe producer gate closure at deadlines before cleanup, so merely
freeing a registry slot cannot hide a still-running Rust future.

Run a fixed boundary trace and 64 seeded schedules of 256 generated commands.
Use a stable, dependency-free integer PRNG. On a mismatch, save the executed
prefix, seed and replayable JSON under ignored `target/`; also print the JSON if
writing fails. Support one explicit seed or JSON trace through documented
test-only environment variables. Reject malformed or oversized replay inputs.
Verify that the harness detects deliberate admission and key-isolation
mutations, then restore the production source before committing.

This samples controlled schedules on a single-thread Tokio executor. It is not
exhaustive model checking, formal verification, OS-thread exploration, crash
recovery or provider-side exactly-once execution. The registry sees opaque keys;
HTTP credential derivation and body limits remain covered by the real HTTP suite.
No production state observation/API hooks, paid APIs, model weights, databases
or new third-party packages. Only enable the existing Tokio test-util feature as
a development dependency. Reuse the current isolated branch and its draft PR.
