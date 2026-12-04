//! Bounded, process-local sharing of cancellation-independent async work.

#[cfg(test)]
mod model_tests;

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_keys: usize,
    /// Total callers, including the caller that starts the producer.
    pub max_callers_per_key: usize,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Overloaded,
    TimedOut,
    Aborted,
}

#[derive(Debug)]
pub struct Coalesced<T> {
    pub value: Arc<T>,
    pub shared: bool,
}

type Published<T> = Option<Result<Arc<T>, Failure>>;

struct Flight<T> {
    result: watch::Sender<Published<T>>,
    callers: AtomicUsize,
}

struct Inner<T> {
    limits: Limits,
    flights: Mutex<HashMap<String, Arc<Flight<T>>>>,
}

pub struct Coalescer<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for Coalescer<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct Caller<T>(Arc<Flight<T>>);

impl<T> Drop for Caller<T> {
    fn drop(&mut self) {
        self.0.callers.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Owns publication even if the spawned task panics or is aborted.
struct Producer<T> {
    inner: Arc<Inner<T>>,
    key: String,
    flight: Arc<Flight<T>>,
    finished: bool,
}

impl<T> Producer<T> {
    fn publish(&mut self, result: Result<Arc<T>, Failure>) {
        let mut flights = self.inner.flights.lock().unwrap();
        if flights
            .get(&self.key)
            .is_some_and(|f| Arc::ptr_eq(f, &self.flight))
        {
            // Retain the value even if there are momentarily no receivers. A
            // caller may have admitted immediately before this publication.
            self.flight.result.send_replace(Some(result));
            flights.remove(&self.key);
        }
        self.finished = true;
    }
}

impl<T> Drop for Producer<T> {
    fn drop(&mut self) {
        if !self.finished {
            self.publish(Err(Failure::Aborted));
        }
    }
}

impl<T: Send + Sync + 'static> Coalescer<T> {
    pub fn new(limits: Limits) -> Result<Self, &'static str> {
        if limits.max_keys == 0 || limits.max_callers_per_key == 0 || limits.timeout.is_zero() {
            return Err("coalescing limits must be positive");
        }
        Ok(Self {
            inner: Arc::new(Inner {
                limits,
                flights: Mutex::new(HashMap::new()),
            }),
        })
    }

    pub async fn run<F, Fut>(&self, key: String, factory: F) -> Result<Coalesced<T>, Failure>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        let (flight, shared) = {
            let mut flights = self.inner.flights.lock().unwrap();
            if let Some(flight) = flights.get(&key) {
                if flight.callers.load(Ordering::Relaxed) >= self.inner.limits.max_callers_per_key {
                    return Err(Failure::Overloaded);
                }
                flight.callers.fetch_add(1, Ordering::Relaxed);
                (Arc::clone(flight), true)
            } else {
                if flights.len() >= self.inner.limits.max_keys {
                    return Err(Failure::Overloaded);
                }
                let (result, _) = watch::channel(None);
                let flight = Arc::new(Flight {
                    result,
                    callers: AtomicUsize::new(1),
                });
                flights.insert(key.clone(), Arc::clone(&flight));
                (flight, false)
            }
        };
        let _caller = Caller(Arc::clone(&flight));
        let mut receiver = flight.result.subscribe();
        if !shared {
            let mut producer = Producer {
                inner: Arc::clone(&self.inner),
                key,
                flight,
                finished: false,
            };
            let deadline = self.inner.limits.timeout;
            tokio::spawn(async move {
                let result = tokio::time::timeout(deadline, async move { factory().await })
                    .await
                    .map(Arc::new)
                    .map_err(|_| Failure::TimedOut);
                producer.publish(result);
            });
        } else {
            // Release a follower's captured payload/headers before waiting.
            drop(factory);
        }
        loop {
            let published = receiver.borrow_and_update().clone();
            if let Some(result) = published {
                return result.map(|value| Coalesced { value, shared });
            }
            if receiver.changed().await.is_err() {
                return Err(Failure::Aborted);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::watch;

    fn limits() -> Limits {
        Limits {
            max_keys: 64,
            max_callers_per_key: 128,
            timeout: Duration::from_secs(2),
        }
    }

    async fn admitted<T: Send + Sync + 'static>(c: &Coalescer<T>, key: &str, count: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let callers = c
                    .inner
                    .flights
                    .lock()
                    .unwrap()
                    .get(key)
                    .map(|f| f.callers.load(Ordering::Relaxed))
                    .unwrap_or(0);
                if callers >= count {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("callers did not join the flight");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hundred_callers_share_one_producer() {
        let c = Coalescer::new(limits()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let (release, gate) = watch::channel(false);
        let mut tasks = Vec::new();
        for _ in 0..100 {
            let c = c.clone();
            let calls = calls.clone();
            let mut gate = gate.clone();
            tasks.push(tokio::spawn(async move {
                c.run("same".into(), move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    gate.wait_for(|v| *v).await.unwrap();
                    42
                })
                .await
                .unwrap()
            }));
        }
        admitted(&c, "same", 100).await;
        release.send(true).unwrap();
        let mut shared = 0;
        for task in tasks {
            let result = task.await.unwrap();
            assert_eq!(*result.value, 42);
            shared += usize::from(result.shared);
        }
        assert_eq!(shared, 99);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(c.inner.flights.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancelling_first_caller_does_not_cancel_other_callers() {
        let c = Coalescer::new(limits()).unwrap();
        let (release, gate) = watch::channel(false);
        let first = {
            let c = c.clone();
            let mut gate = gate.clone();
            tokio::spawn(async move {
                c.run("key".into(), move || async move {
                    gate.wait_for(|v| *v).await.unwrap();
                    7
                })
                .await
            })
        };
        admitted(&c, "key", 1).await;
        let other = {
            let c = c.clone();
            tokio::spawn(async move { c.run("key".into(), || async { 99 }).await.unwrap() })
        };
        admitted(&c, "key", 2).await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        release.send(true).unwrap();
        assert_eq!(*other.await.unwrap().value, 7);
        assert!(c.inner.flights.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn bounded_admission_rejects_keys_and_callers_then_reuses_capacity() {
        let c = Coalescer::new(Limits {
            max_keys: 1,
            max_callers_per_key: 2,
            ..limits()
        })
        .unwrap();
        let (release, gate) = watch::channel(false);
        let first = {
            let c = c.clone();
            let mut gate = gate.clone();
            tokio::spawn(async move {
                c.run("a".into(), move || async move {
                    gate.wait_for(|v| *v).await.unwrap();
                    1
                })
                .await
            })
        };
        admitted(&c, "a", 1).await;
        let second = {
            let c = c.clone();
            tokio::spawn(async move { c.run("a".into(), || async { 2 }).await })
        };
        admitted(&c, "a", 2).await;
        assert_eq!(
            c.run("a".into(), || async { 3 }).await.unwrap_err(),
            Failure::Overloaded
        );
        assert_eq!(
            c.run("b".into(), || async { 3 }).await.unwrap_err(),
            Failure::Overloaded
        );
        release.send(true).unwrap();
        assert_eq!(*first.await.unwrap().unwrap().value, 1);
        assert_eq!(*second.await.unwrap().unwrap().value, 1);
        assert_eq!(*c.run("b".into(), || async { 3 }).await.unwrap().value, 3);
    }

    #[tokio::test]
    async fn deadline_releases_capacity_and_allows_a_new_attempt() {
        let c = Coalescer::new(Limits {
            timeout: Duration::from_millis(20),
            ..limits()
        })
        .unwrap();
        let result = c.run("key".into(), std::future::pending::<u8>).await;
        assert_eq!(result.unwrap_err(), Failure::TimedOut);
        assert!(c.inner.flights.lock().unwrap().is_empty());
        assert_eq!(*c.run("key".into(), || async { 5 }).await.unwrap().value, 5);
    }

    #[tokio::test]
    async fn abandoning_all_callers_does_not_leak_the_producer_slot() {
        let c = Coalescer::new(Limits {
            timeout: Duration::from_millis(20),
            ..limits()
        })
        .unwrap();
        let caller = {
            let c = c.clone();
            tokio::spawn(async move { c.run("key".into(), std::future::pending::<u8>).await })
        };
        admitted(&c, "key", 1).await;
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), async {
            while !c.inner.flights.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("abandoned producer did not release its slot");
        assert_eq!(*c.run("key".into(), || async { 9 }).await.unwrap().value, 9);
    }

    #[tokio::test]
    async fn producer_panic_wakes_callers_and_cleans_up() {
        let c = Coalescer::<u8>::new(limits()).unwrap();
        let result = c
            .run("key".into(), || async {
                panic!("simulated producer panic")
            })
            .await;
        assert_eq!(result.unwrap_err(), Failure::Aborted);
        assert!(c.inner.flights.lock().unwrap().is_empty());
        assert_eq!(*c.run("key".into(), || async { 6 }).await.unwrap().value, 6);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn completion_and_admission_cannot_lose_a_result() {
        let c = Coalescer::new(limits()).unwrap();
        for _ in 0..100 {
            let (a, b) = tokio::time::timeout(Duration::from_secs(1), async {
                tokio::join!(
                    c.run("key".into(), || async { 8 }),
                    c.run("key".into(), || async { 8 })
                )
            })
            .await
            .expect("completion race stranded a caller");
            assert_eq!(*a.unwrap().value, 8);
            assert_eq!(*b.unwrap().value, 8);
        }
        assert!(c.inner.flights.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_value_is_not_retained_after_the_flight() {
        let c = Coalescer::<Result<u8, &str>>::new(limits()).unwrap();
        assert_eq!(
            *c.run("key".into(), || async { Err("upstream failed") })
                .await
                .unwrap()
                .value,
            Err("upstream failed")
        );
        assert_eq!(
            *c.run("key".into(), || async { Ok(1) }).await.unwrap().value,
            Ok(1)
        );
    }

    #[test]
    fn limits_must_be_positive() {
        assert!(Coalescer::<u8>::new(Limits {
            max_keys: 0,
            ..limits()
        })
        .is_err());
        assert!(Coalescer::<u8>::new(Limits {
            max_callers_per_key: 0,
            ..limits()
        })
        .is_err());
        assert!(Coalescer::<u8>::new(Limits {
            timeout: Duration::ZERO,
            ..limits()
        })
        .is_err());
    }
}
