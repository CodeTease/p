use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};

use anyhow::Result;

/// Identity of one task execution within a single `p` invocation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskKey {
    name: String,
    args: Vec<String>,
}

impl TaskKey {
    pub fn new(name: &str, args: &[String]) -> Self {
        Self {
            name: name.to_string(),
            args: args.to_vec(),
        }
    }
}

/// Cloneable failure that remembers which task actually failed.
#[derive(Clone, Debug)]
pub struct TaskFailure {
    message: Arc<str>,
    origin: TaskKey,
}

impl TaskFailure {
    pub fn new(origin: TaskKey, message: impl Into<String>) -> Self {
        Self {
            message: message.into().into(),
            origin,
        }
    }

    pub fn origin(&self) -> &TaskKey {
        &self.origin
    }

    pub fn with_context(&self, context: impl AsRef<str>) -> Self {
        Self {
            message: format!("{}: {}", context.as_ref(), self.message).into(),
            origin: self.origin.clone(),
        }
    }
}

impl fmt::Display for TaskFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TaskFailure {}

/// Shared execution state for one invocation. A task is executed by the first
/// caller that claims its key; concurrent and later callers share its outcome.
pub struct RunState {
    entries: Mutex<HashMap<TaskKey, Arc<TaskEntry>>>,
}

impl RunState {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn run_once<F>(&self, key: TaskKey, execute: F) -> Result<(), TaskFailure>
    where
        F: FnOnce() -> Result<()>,
    {
        let current = thread::current().id();
        let (entry, is_owner) = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = entries.get(&key) {
                (Arc::clone(entry), false)
            } else {
                let entry = Arc::new(TaskEntry {
                    slot: Mutex::new(TaskSlot::Running(current)),
                    done: Condvar::new(),
                });
                entries.insert(key.clone(), Arc::clone(&entry));
                (entry, true)
            }
        };

        if !is_owner {
            return entry.wait_for_result(&key, current);
        }

        let guard = CompletionGuard {
            entry: Arc::clone(&entry),
            key: key.clone(),
            finished: false,
        };
        let outcome = execute().map_err(|error| {
            match error.downcast::<TaskFailure>() {
                Ok(failure) => failure,
                Err(other) => TaskFailure::new(key.clone(), other.to_string()),
            }
        });
        guard.finish(outcome.clone());
        outcome
    }
}

impl Default for RunState {
    fn default() -> Self {
        Self::new()
    }
}

struct TaskEntry {
    slot: Mutex<TaskSlot>,
    done: Condvar,
}

enum TaskSlot {
    Running(ThreadId),
    Finished(Result<(), TaskFailure>),
}

impl TaskEntry {
    fn wait_for_result(&self, key: &TaskKey, current: ThreadId) -> Result<(), TaskFailure> {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            match &*slot {
                TaskSlot::Finished(result) => return result.clone(),
                TaskSlot::Running(owner) if *owner == current => {
                    return Err(TaskFailure::new(
                        key.clone(),
                        format!(
                            "🔄 Circular dependency detected while re-entering '{}'",
                            key.name
                        ),
                    ));
                }
                TaskSlot::Running(_) => {
                    slot = self
                        .done
                        .wait(slot)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }

    fn finish(&self, outcome: Result<(), TaskFailure>) {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = TaskSlot::Finished(outcome);
        self.done.notify_all();
    }
}

struct CompletionGuard {
    entry: Arc<TaskEntry>,
    key: TaskKey,
    finished: bool,
}

impl CompletionGuard {
    fn finish(mut self, outcome: Result<(), TaskFailure>) {
        self.entry.finish(outcome);
        self.finished = true;
    }
}

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.entry.finish(Err(TaskFailure::new(
                self.key.clone(),
                format!("Task '{}' panicked before completing", self.key.name),
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn concurrent_callers_execute_the_task_once() {
        let state = Arc::new(RunState::new());
        let executions = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let state = Arc::clone(&state);
                let executions = Arc::clone(&executions);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    state.run_once(TaskKey::new("shared", &[]), || {
                        executions.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(25));
                        Ok(())
                    })
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_task_shares_the_same_failure() {
        let state = Arc::new(RunState::new());
        let executions = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));

        let handles: Vec<_> = (0..2)
            .map(|_| {
                let state = Arc::clone(&state);
                let executions = Arc::clone(&executions);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    state.run_once(TaskKey::new("broken", &[]), || {
                        executions.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(25));
                        anyhow::bail!("boom")
                    })
                })
            })
            .collect();

        for handle in handles {
            let failure = handle.join().unwrap().unwrap_err();
            assert_eq!(failure.to_string(), "boom");
        }
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn reentrant_claim_reports_a_cycle_instead_of_waiting_forever() {
        let state = Arc::new(RunState::new());
        let inner_state = Arc::clone(&state);
        let key = TaskKey::new("loop", &[]);
        let inner_key = key.clone();

        state
            .run_once(key, move || {
                let failure = inner_state.run_once(inner_key, || Ok(())).unwrap_err();
                assert!(failure.to_string().contains("Circular dependency"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_panicking_task_releases_waiters() {
        let state = Arc::new(RunState::new());
        let key = TaskKey::new("panic", &[]);
        let owner_state = Arc::clone(&state);
        let owner_key = key.clone();
        let (entered_sender, entered_receiver) = std::sync::mpsc::channel();
        let owner = thread::spawn(move || {
            owner_state.run_once(owner_key, move || {
                entered_sender.send(()).unwrap();
                panic!("unexpected panic")
            })
        });
        entered_receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("owner did not start");

        let waiter_state = Arc::clone(&state);
        let waiter_key = key.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiter = thread::spawn(move || {
            let result = waiter_state.run_once(waiter_key, || Ok(()));
            sender.send(result).unwrap();
        });

        let result = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("waiter was not released after the owner panicked");
        let failure = result.unwrap_err();
        assert!(failure.to_string().contains("panicked before completing"));

        assert!(owner.join().is_err());
        waiter.join().unwrap();
    }
}
