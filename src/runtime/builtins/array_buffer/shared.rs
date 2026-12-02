use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Condvar, Mutex, PoisonError, RwLock},
    time::{Duration, Instant},
};

pub(in crate::runtime) struct SharedBytes {
    pub(super) bytes: RwLock<Vec<u8>>,
    waiters: Mutex<HashMap<usize, VecDeque<Arc<Waiter>>>>,
}

struct Waiter {
    state: Mutex<WaitState>,
    changed: Condvar,
    deadline: Option<Instant>,
    wake: Option<AsyncWake>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitState {
    Waiting,
    Finished(WaitResult),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::runtime) enum WaitResult {
    NotEqual,
    TimedOut,
    Ok,
}

impl WaitResult {
    pub(in crate::runtime) fn as_str(self) -> &'static str {
        match self {
            Self::NotEqual => "not-equal",
            Self::TimedOut => "timed-out",
            Self::Ok => "ok",
        }
    }
}

pub(in crate::runtime) struct AsyncWake {
    pub(in crate::runtime) id: u64,
    pub(in crate::runtime) inbox: Arc<WaitInbox>,
}

pub(in crate::runtime) struct ReadyWait {
    pub(in crate::runtime) id: u64,
    pub(in crate::runtime) result: WaitResult,
    pub(in crate::runtime) same_agent: bool,
}

#[derive(Default)]
pub(in crate::runtime) struct WaitInbox {
    ready: Mutex<Vec<ReadyWait>>,
    changed: Condvar,
}

impl WaitInbox {
    fn push(&self, completion: ReadyWait) {
        self.ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(completion);
        self.changed.notify_one();
    }

    pub(in crate::runtime) fn count(&self) -> usize {
        self.ready
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub(in crate::runtime) fn take(&self) -> Vec<ReadyWait> {
        std::mem::take(&mut *self.ready.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(in crate::runtime) fn wait(&self, timeout: Duration) -> bool {
        let events = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        let (events, _) = self
            .changed
            .wait_timeout_while(events, timeout, |events| events.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        !events.is_empty()
    }
}

pub(in crate::runtime) struct AsyncWait {
    data: Arc<SharedBytes>,
    offset: usize,
    waiter: Arc<Waiter>,
}

impl AsyncWait {
    pub(in crate::runtime) fn deadline(&self) -> Option<Instant> {
        self.waiter.deadline
    }

    pub(in crate::runtime) fn is_due(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|deadline| deadline <= now)
            && *self
                .waiter
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                == WaitState::Waiting
    }

    pub(in crate::runtime) fn expire(&self, now: Instant) -> bool {
        if !self.deadline().is_some_and(|deadline| deadline <= now) {
            return false;
        }
        let mut state = self
            .waiter
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *state != WaitState::Waiting {
            return false;
        }
        *state = WaitState::Finished(WaitResult::TimedOut);
        true
    }
}

impl Drop for AsyncWait {
    fn drop(&mut self) {
        self.data.remove_waiter(self.offset, &self.waiter);
    }
}

impl SharedBytes {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: RwLock::new(bytes),
            waiters: Mutex::new(HashMap::new()),
        }
    }

    fn register(
        &self,
        offset: usize,
        expected: &[u8],
        timeout: Option<Duration>,
        wake: Option<AsyncWake>,
    ) -> std::result::Result<Arc<Waiter>, WaitResult> {
        // The value check and queue insertion are ordered with respect to notify.
        let mut queues = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = self.bytes.read().unwrap_or_else(PoisonError::into_inner);
        if bytes[offset..offset + expected.len()] != *expected {
            return Err(WaitResult::NotEqual);
        }
        if timeout == Some(Duration::ZERO) {
            return Err(WaitResult::TimedOut);
        }
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        let waiter = Arc::new(Waiter {
            state: Mutex::new(WaitState::Waiting),
            changed: Condvar::new(),
            deadline,
            wake,
        });
        queues.entry(offset).or_default().push_back(waiter.clone());
        Ok(waiter)
    }

    pub(in crate::runtime) fn wait(
        &self,
        offset: usize,
        expected: &[u8],
        timeout: Option<Duration>,
    ) -> WaitResult {
        let waiter = match self.register(offset, expected, timeout, None) {
            Ok(waiter) => waiter,
            Err(result) => return result,
        };
        let mut state = waiter.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(deadline) = waiter.deadline {
            state = waiter
                .changed
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |state| *state == WaitState::Waiting,
                )
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        } else {
            state = waiter
                .changed
                .wait_while(state, |state| *state == WaitState::Waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if let WaitState::Finished(result) = *state {
            return result;
        }
        *state = WaitState::Finished(WaitResult::TimedOut);
        drop(state);
        self.remove_waiter(offset, &waiter);
        WaitResult::TimedOut
    }

    pub(in crate::runtime) fn wait_async(
        self: &Arc<Self>,
        offset: usize,
        expected: &[u8],
        timeout: Option<Duration>,
        wake: AsyncWake,
    ) -> std::result::Result<AsyncWait, WaitResult> {
        self.register(offset, expected, timeout, Some(wake))
            .map(|waiter| AsyncWait {
                data: self.clone(),
                offset,
                waiter,
            })
    }

    pub(in crate::runtime) fn notify(
        &self,
        offset: usize,
        count: usize,
        notifier: Option<&Arc<WaitInbox>>,
    ) -> usize {
        let mut queues = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(queue) = queues.get_mut(&offset) else {
            return 0;
        };
        let mut notified = 0;
        while notified < count {
            let Some(waiter) = queue.pop_front() else {
                break;
            };
            let mut state = waiter.state.lock().unwrap_or_else(PoisonError::into_inner);
            if *state != WaitState::Waiting {
                continue;
            }
            let result = if waiter
                .deadline
                .is_some_and(|deadline| deadline <= Instant::now())
            {
                WaitResult::TimedOut
            } else {
                notified += 1;
                WaitResult::Ok
            };
            *state = WaitState::Finished(result);
            if let Some(wake) = &waiter.wake {
                wake.inbox.push(ReadyWait {
                    id: wake.id,
                    result,
                    same_agent: result == WaitResult::Ok
                        && notifier.is_some_and(|inbox| Arc::ptr_eq(inbox, &wake.inbox)),
                });
            } else {
                waiter.changed.notify_one();
            }
        }
        if queue.is_empty() {
            queues.remove(&offset);
        }
        notified
    }

    fn remove_waiter(&self, offset: usize, waiter: &Arc<Waiter>) {
        let mut queues = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(queue) = queues.get_mut(&offset) {
            queue.retain(|candidate| !Arc::ptr_eq(candidate, waiter));
            if queue.is_empty() {
                queues.remove(&offset);
            }
        }
    }
}
