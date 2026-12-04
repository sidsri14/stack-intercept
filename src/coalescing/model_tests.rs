//! Sample controlled schedules against an independent model of the real registry.
//! This does not explore OS threads, HTTP key derivation or provider side effects.

use super::{Coalesced, Coalescer, Failure, Limits};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::oneshot;

const MAX_TRACE_BYTES: u64 = 1_048_576;
const MAX_EVENTS: usize = 10_000;
type Payload = Result<u64, u64>;
type Running = Pin<Box<dyn Future<Output = Result<Coalesced<Payload>, Failure>> + Send>>;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    version: u8,
    seed: u64,
    max_keys: usize,
    max_callers: usize,
    timeout_ticks: u64,
    events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Start { key: u8 },
    Hold { caller: u64 },
    Poll { caller: u64 },
    Cancel { caller: u64 },
    Finish { producer: u64, failed: bool },
    Advance { ticks: u64 },
}

impl Trace {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || !(1..=8).contains(&self.max_keys)
            || !(1..=64).contains(&self.max_callers)
            || !(1..=1_000).contains(&self.timeout_ticks)
            || self.events.len() > MAX_EVENTS
        {
            return Err("unsupported version or out-of-bounds trace limits".into());
        }
        for event in &self.events {
            if matches!(event, Event::Start { key } if *key >= 8)
                || matches!(event, Event::Advance { ticks } if *ticks > 1_000)
            {
                return Err("out-of-bounds key or virtual-time increment".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Outcome {
    Value { payload: Payload, shared: bool },
    Overloaded,
    TimedOut,
    Aborted,
}

#[derive(Debug, Default, Serialize)]
struct Stats {
    producers: usize,
    joins: usize,
    overloads: usize,
    cancellations: usize,
    successes: usize,
    failed_values: usize,
    timeouts: usize,
}

struct ModelFlight {
    producer: u64,
    deadline: u64,
    callers: BTreeMap<u64, bool>,
}

/// Plain protocol state: no watch channels, atomics, runtime or production helpers.
struct Model {
    now: u64,
    next_caller: u64,
    flights: BTreeMap<u8, ModelFlight>,
    ready: BTreeMap<u64, Outcome>,
    held: BTreeSet<u64>,
    started: BTreeSet<u64>,
    stats: Stats,
}

impl Model {
    fn new() -> Self {
        Self {
            now: 0,
            next_caller: 0,
            flights: BTreeMap::new(),
            ready: BTreeMap::new(),
            held: BTreeSet::new(),
            started: BTreeSet::new(),
            stats: Stats::default(),
        }
    }

    fn retire(&mut self, key: u8, payload: Option<Payload>) {
        let flight = self.flights.remove(&key).unwrap();
        for (caller, shared) in flight.callers {
            let outcome = match payload {
                Some(payload) => Outcome::Value { payload, shared },
                None => Outcome::TimedOut,
            };
            self.ready.insert(caller, outcome);
        }
    }

    fn apply(&mut self, trace: &Trace, event: &Event) {
        match *event {
            Event::Start { key } => {
                let caller = self.next_caller;
                self.next_caller += 1;
                if let Some(flight) = self.flights.get_mut(&key) {
                    if flight.callers.len() == trace.max_callers {
                        self.ready.insert(caller, Outcome::Overloaded);
                        self.stats.overloads += 1;
                    } else {
                        flight.callers.insert(caller, true);
                        self.stats.joins += 1;
                    }
                } else if self.flights.len() == trace.max_keys {
                    self.ready.insert(caller, Outcome::Overloaded);
                    self.stats.overloads += 1;
                } else {
                    self.flights.insert(
                        key,
                        ModelFlight {
                            producer: caller,
                            deadline: self.now + trace.timeout_ticks,
                            callers: BTreeMap::from([(caller, false)]),
                        },
                    );
                    self.started.insert(caller);
                    self.stats.producers += 1;
                }
            }
            Event::Hold { caller } => {
                if self.ready.contains_key(&caller)
                    || self
                        .flights
                        .values()
                        .any(|f| f.callers.contains_key(&caller))
                {
                    self.held.insert(caller);
                }
            }
            Event::Poll { caller } => {
                self.held.remove(&caller);
            }
            Event::Cancel { caller } => {
                self.held.remove(&caller);
                self.ready.remove(&caller);
                for flight in self.flights.values_mut() {
                    if flight.callers.remove(&caller).is_some() {
                        self.stats.cancellations += 1;
                    }
                }
                // A flight with zero callers still owns capacity until it ends.
            }
            Event::Finish { producer, failed } => {
                let key = self
                    .flights
                    .iter()
                    .find(|(_, flight)| flight.producer == producer)
                    .map(|(&key, _)| key);
                if let Some(key) = key {
                    let payload = if failed {
                        self.stats.failed_values += 1;
                        Err(producer)
                    } else {
                        self.stats.successes += 1;
                        Ok(producer)
                    };
                    self.retire(key, Some(payload));
                }
            }
            Event::Advance { ticks } => {
                self.now += ticks;
                let expired: Vec<_> = self
                    .flights
                    .iter()
                    .filter(|(_, flight)| flight.deadline <= self.now)
                    .map(|(&key, _)| key)
                    .collect();
                for key in expired {
                    self.stats.timeouts += 1;
                    self.retire(key, None);
                }
            }
        }
    }
}

fn key_text(key: u8) -> String {
    // Opaque labels only: HTTP identity construction is tested by the HTTP suite.
    format!(
        "tenant-{}/credential-{}/payload-{}",
        key / 4,
        key / 2 % 2,
        key % 2
    )
}

struct Driver {
    coalescer: Coalescer<Payload>,
    next_caller: u64,
    callers: BTreeMap<u64, Running>,
    controls: BTreeMap<u64, oneshot::Sender<Payload>>,
    held: BTreeSet<u64>,
    starts: Arc<Mutex<BTreeMap<u64, usize>>>,
}

impl Driver {
    fn new(trace: &Trace) -> Self {
        Self {
            coalescer: Coalescer::new(Limits {
                max_keys: trace.max_keys,
                max_callers_per_key: trace.max_callers,
                timeout: Duration::from_millis(trace.timeout_ticks),
            })
            .unwrap(),
            next_caller: 0,
            callers: BTreeMap::new(),
            controls: BTreeMap::new(),
            held: BTreeSet::new(),
            starts: Arc::default(),
        }
    }

    async fn apply(&mut self, event: &Event) {
        match *event {
            Event::Start { key } => {
                let caller = self.next_caller;
                self.next_caller += 1;
                let coalescer = self.coalescer.clone();
                let starts = self.starts.clone();
                let (send, receive) = oneshot::channel();
                self.controls.insert(caller, send);
                self.callers.insert(
                    caller,
                    Box::pin(async move {
                        coalescer
                            .run(key_text(key), move || {
                                *starts.lock().unwrap().entry(caller).or_default() += 1;
                                async move { receive.await.expect("driver lost a live producer") }
                            })
                            .await
                    }),
                );
            }
            Event::Hold { caller } => {
                if self.callers.contains_key(&caller) {
                    self.held.insert(caller);
                }
            }
            Event::Poll { caller } => {
                self.held.remove(&caller);
            }
            Event::Cancel { caller } => {
                self.held.remove(&caller);
                self.callers.remove(&caller);
            }
            Event::Finish { producer, failed } => {
                if let Some(send) = self.controls.remove(&producer) {
                    let _ = send.send(if failed { Err(producer) } else { Ok(producer) });
                }
            }
            Event::Advance { ticks } => {
                tokio::time::advance(Duration::from_millis(ticks)).await;
            }
        }
    }

    fn poll_callers(&mut self, ready: &mut BTreeMap<u64, Outcome>) {
        let waker = futures_util::task::noop_waker();
        let mut context = Context::from_waker(&waker);
        let held = &self.held;
        self.callers.retain(|&caller, future| {
            if held.contains(&caller) {
                return true;
            }
            if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                let outcome = match result {
                    Ok(value) => Outcome::Value {
                        payload: *value.value,
                        shared: value.shared,
                    },
                    Err(Failure::Overloaded) => Outcome::Overloaded,
                    Err(Failure::TimedOut) => Outcome::TimedOut,
                    Err(Failure::Aborted) => Outcome::Aborted,
                };
                ready.insert(caller, outcome);
                false
            } else {
                true
            }
        });
    }

    async fn checkpoint(&mut self, model: &mut Model) -> Result<(), String> {
        let mut actual = BTreeMap::new();
        self.poll_callers(&mut actual); // Admission happens inside the actual future.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        self.poll_callers(&mut actual);
        let expected: BTreeMap<_, _> = model
            .ready
            .iter()
            .filter(|(caller, _)| !model.held.contains(caller))
            .map(|(&caller, outcome)| (caller, outcome.clone()))
            .collect();
        model.ready.retain(|caller, _| model.held.contains(caller));
        if actual != expected {
            return Err(format!(
                "caller outcomes: actual={actual:?}, expected={expected:?}"
            ));
        }
        let snapshot: BTreeMap<_, _> = self
            .coalescer
            .inner
            .flights
            .lock()
            .unwrap()
            .iter()
            .map(|(key, flight)| {
                (
                    key.clone(),
                    flight.callers.load(std::sync::atomic::Ordering::Relaxed),
                )
            })
            .collect();
        let expected: BTreeMap<_, _> = model
            .flights
            .iter()
            .map(|(&key, flight)| (key_text(key), flight.callers.len()))
            .collect();
        if snapshot != expected {
            return Err(format!(
                "registry: actual={snapshot:?}, expected={expected:?}"
            ));
        }
        let starts = self.starts.lock().unwrap();
        let expected: BTreeMap<_, _> = model.started.iter().map(|&id| (id, 1)).collect();
        if *starts != expected {
            return Err(format!(
                "factory starts: actual={starts:?}, expected={expected:?}"
            ));
        }
        let producers: BTreeSet<_> = model.flights.values().map(|f| f.producer).collect();
        for (&producer, gate) in &self.controls {
            let open = !gate.is_closed();
            let expected = producers.contains(&producer);
            if open != expected {
                return Err(format!(
                    "producer gate {producer}: open={open}, expected={expected}"
                ));
            }
        }
        Ok(())
    }

    async fn cleanup(&mut self, timeout: u64) {
        self.callers.clear();
        tokio::time::advance(Duration::from_millis(timeout + 1)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        self.controls.clear();
    }
}

struct Mismatch {
    detail: String,
    prefix: Trace,
}

async fn run_trace(trace: &Trace) -> Result<Stats, Mismatch> {
    trace.validate().map_err(|detail| Mismatch {
        detail,
        prefix: trace.clone(),
    })?;
    let mut model = Model::new();
    let mut driver = Driver::new(trace);
    let mut events = trace.events.clone();
    events.push(Event::Advance {
        ticks: trace.timeout_ticks + 1,
    });
    for (index, event) in events.iter().enumerate() {
        model.apply(trace, event);
        driver.apply(event).await;
        if let Err(detail) = driver.checkpoint(&mut model).await {
            driver.cleanup(trace.timeout_ticks).await;
            return Err(Mismatch {
                detail: format!("command {index} {event:?}: {detail}"),
                prefix: Trace {
                    // The final drain is implicit in every replay. Preserve
                    // only explicit commands, keeping even MAX_EVENTS replayable.
                    events: trace.events[..(index + 1).min(trace.events.len())].to_vec(),
                    ..trace.clone()
                },
            });
        }
    }
    driver.cleanup(trace.timeout_ticks).await;
    Ok(model.stats)
}

async fn verify(trace: &Trace) -> Stats {
    match run_trace(trace).await {
        Ok(stats) => stats,
        Err(mismatch) => {
            let json = serde_json::to_string_pretty(&mismatch.prefix).unwrap();
            let path = format!("target/coalescing-model-failure-{}.json", trace.seed);
            let saved =
                std::fs::create_dir_all("target").and_then(|_| std::fs::write(&path, &json));
            panic!(
                "seed {}: {}; trace={path}, write={saved:?}\n{json}",
                trace.seed, mismatch.detail
            );
        }
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // SplitMix64: specified wrapping arithmetic, stable across platforms.
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}

fn generated(seed: u64) -> Trace {
    let mut random = Random(seed);
    let mut callers = 0u64;
    let mut events = Vec::new();
    for _ in 0..256 {
        let op = random.next() % 10;
        let event = if op < 5 {
            callers += 1;
            Event::Start {
                key: (random.next() % 8) as u8,
            }
        } else if op < 9 {
            let id = callers.saturating_sub(16) + random.next() % callers.clamp(1, 16);
            if op < 7 {
                Event::Cancel { caller: id }
            } else {
                Event::Finish {
                    producer: id,
                    failed: random.next() & 1 == 0,
                }
            }
        } else {
            Event::Advance {
                ticks: random.next() % 12,
            }
        };
        events.push(event);
    }
    Trace {
        version: 1,
        seed,
        max_keys: 3,
        max_callers: 3,
        timeout_ticks: 10,
        events,
    }
}

fn read_trace(path: &str) -> Result<Trace, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut json = String::new();
    file.take(MAX_TRACE_BYTES + 1)
        .read_to_string(&mut json)
        .map_err(|e| e.to_string())?;
    if json.len() as u64 > MAX_TRACE_BYTES {
        return Err("trace exceeds 1 MiB".into());
    }
    let trace: Trace = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    trace.validate()?;
    Ok(trace)
}

#[tokio::test(start_paused = true)]
async fn fixed_boundary_trace_matches_reference_model() {
    let trace: Trace = serde_json::from_str(include_str!(
        "../../docs/benchmarks/coalescing-model-regression.json"
    ))
    .unwrap();
    let stats = verify(&trace).await;
    assert!(stats.joins > 0 && stats.overloads > 0 && stats.cancellations > 0);
    assert!(stats.successes > 0 && stats.failed_values > 0 && stats.timeouts > 0);
}

#[tokio::test(start_paused = true)]
async fn old_unpolled_callers_do_not_change_a_replacement_flight() {
    for release_old in [Event::Poll { caller: 0 }, Event::Cancel { caller: 0 }] {
        let trace = Trace {
            version: 1,
            seed: u64::MAX - 1,
            max_keys: 1,
            max_callers: 1,
            timeout_ticks: 10,
            events: vec![
                Event::Start { key: 0 },
                Event::Hold { caller: 0 },
                Event::Finish {
                    producer: 0,
                    failed: false,
                },
                Event::Start { key: 0 },
                Event::Start { key: 0 },
                release_old,
                Event::Start { key: 0 },
                Event::Finish {
                    producer: 1,
                    failed: false,
                },
            ],
        };
        let stats = verify(&trace).await;
        assert_eq!(stats.producers, 2);
        assert_eq!(stats.overloads, 2);
    }
}

#[tokio::test(start_paused = true)]
async fn abandoned_producer_future_is_dropped_at_deadline() {
    let trace = Trace {
        version: 1,
        seed: u64::MAX - 2,
        max_keys: 1,
        max_callers: 1,
        timeout_ticks: 10,
        events: vec![
            Event::Start { key: 0 },
            Event::Cancel { caller: 0 },
            Event::Advance { ticks: 10 },
        ],
    };
    // Check receiver lifetime before cleanup drops its sender.
    let stats = verify(&trace).await;
    assert_eq!(stats.cancellations, 1);
    assert_eq!(stats.timeouts, 1);
}

#[tokio::test(start_paused = true)]
async fn seeded_schedules_match_reference_model() {
    let path = std::env::var("STACK_INTERCEPT_MODEL_TRACE")
        .ok()
        .filter(|value| !value.is_empty());
    let seed = std::env::var("STACK_INTERCEPT_MODEL_SEED")
        .ok()
        .filter(|value| !value.is_empty());
    assert!(path.is_none() || seed.is_none(), "choose a seed OR a trace");
    let traces = if let Some(path) = path.as_deref() {
        vec![read_trace(path).expect("invalid replay trace")]
    } else if let Some(seed) = seed.as_deref() {
        vec![generated(seed.parse().expect("seed must be a u64"))]
    } else {
        (0..64).map(generated).collect()
    };
    let mut totals = [0; 7];
    for trace in &traces {
        let stats = verify(trace).await;
        for (total, count) in totals.iter_mut().zip([
            stats.producers,
            stats.joins,
            stats.overloads,
            stats.cancellations,
            stats.successes,
            stats.failed_values,
            stats.timeouts,
        ]) {
            *total += count;
        }
    }
    if path.is_none() && seed.is_none() {
        assert!(
            totals.iter().all(|&count| count > 0),
            "missing coverage: {totals:?}"
        );
    }
    println!(
        "model schedules={} generated_commands={} totals={totals:?}",
        traces.len(),
        traces.iter().map(|t| t.events.len()).sum::<usize>()
    );
}

#[test]
fn generated_trace_is_stable_and_json_round_trips() {
    assert_eq!(Random(0).next(), 16_294_208_416_658_607_535);
    let trace = generated(7);
    assert_eq!(trace, generated(7));
    assert_ne!(trace, generated(8));
    assert_eq!(
        trace,
        serde_json::from_str(&serde_json::to_string(&trace).unwrap()).unwrap()
    );
}

#[test]
fn replay_rejects_unbounded_or_unknown_inputs() {
    let mut trace = generated(0);
    trace.events = vec![Event::Advance { ticks: 1_001 }];
    assert!(trace.validate().is_err());
    trace.events = vec![Event::Start { key: 8 }];
    assert!(trace.validate().is_err());
    trace.events = vec![Event::Advance { ticks: 1 }; MAX_EVENTS + 1];
    assert!(trace.validate().is_err());
    trace.events.clear();
    trace.max_keys = 0;
    assert!(trace.validate().is_err());
    trace.max_keys = 3;
    trace.version = 2;
    assert!(trace.validate().is_err());
    let json = serde_json::to_string(&generated(0)).unwrap();
    assert!(
        serde_json::from_str::<Trace>(&json.replacen("\"version\"", "\"unknown\"", 1)).is_err()
    );
}
