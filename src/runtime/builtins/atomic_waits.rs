use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::runtime::{
    Context, Promise, Value,
    builtins::array_buffer::{AsyncWait, AsyncWake, ReadyWait, WaitInbox, WaitResult},
};

#[derive(Default)]
pub(in crate::runtime) struct AtomicWaits {
    inbox: Option<Arc<WaitInbox>>,
    next_id: u64,
    pending: BTreeMap<u64, PendingWait>,
}

struct PendingWait {
    wait: AsyncWait,
    promise: Rc<Promise>,
}

impl AtomicWaits {
    pub(in crate::runtime) fn inbox(&self) -> Option<&Arc<WaitInbox>> {
        self.inbox.as_ref()
    }

    pub(in crate::runtime) fn reserve(&mut self) -> AsyncWake {
        let id = self.next_id;
        self.next_id += 1;
        AsyncWake {
            id,
            inbox: self.inbox.get_or_insert_with(Arc::default).clone(),
        }
    }

    pub(in crate::runtime) fn register(&mut self, id: u64, wait: AsyncWait) -> Value {
        let promise = Promise::pending();
        self.pending.insert(
            id,
            PendingWait {
                wait,
                promise: promise.clone(),
            },
        );
        Value::Promise(promise)
    }

    pub(in crate::runtime) fn ready_count(&self) -> usize {
        if self.pending.is_empty() {
            return 0;
        }
        let now = Instant::now();
        self.inbox.as_ref().map_or(0, |inbox| inbox.count())
            + self
                .pending
                .values()
                .filter(|pending| pending.wait.is_due(now))
                .count()
    }

    fn wait(&self, max_wait: Duration) -> bool {
        let Some(inbox) = self.inbox().filter(|_| !self.pending.is_empty()) else {
            return false;
        };
        let deadline = self
            .pending
            .values()
            .filter_map(|pending| pending.wait.deadline())
            .min();
        let duration = deadline
            .map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(max_wait)
            })
            .unwrap_or(max_wait);
        inbox.wait(duration) || deadline.is_some_and(|deadline| deadline <= Instant::now())
    }

    fn take_ready(&mut self) -> Vec<(Rc<Promise>, ReadyWait)> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let mut ready = self
            .inbox
            .as_ref()
            .map_or_else(Vec::new, |inbox| inbox.take());
        let now = Instant::now();
        let mut expired = Vec::new();
        for (&id, pending) in &self.pending {
            if pending.wait.expire(now) {
                expired.push((pending.wait.deadline(), id));
            }
        }
        expired.sort_unstable();
        ready.extend(expired.into_iter().map(|(_, id)| ReadyWait {
            id,
            result: WaitResult::TimedOut,
            same_agent: false,
        }));
        ready
            .into_iter()
            .filter_map(|completion| {
                self.pending
                    .remove(&completion.id)
                    .map(|pending| (pending.promise, completion))
            })
            .collect()
    }
}

impl Context {
    /// Wait for an Atomics.waitAsync result to become runnable.
    ///
    /// This host call returns immediately if a job is already queued or the
    /// context has no pending atomic waits. When it returns true, run_jobs
    /// can process the result and any Promise reactions.
    pub fn wait_for_job(&self, timeout: Duration) -> bool {
        self.pending_jobs() != 0 || self.atomic_waits.wait(timeout)
    }

    pub(in crate::runtime) fn queue_ready_atomic_waits(&mut self) {
        for (promise, completion) in self.atomic_waits.take_ready() {
            let value = Value::String(completion.result.as_str().into());
            self.queue_atomic_wait_completion(promise, value, completion.same_agent);
        }
    }
}
