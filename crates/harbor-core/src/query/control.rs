use crate::error::DatabaseError;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Queries {
    active: Mutex<Option<(String, Arc<Running>)>>,
}

struct Running {
    cancelled: AtomicBool,
    deadline: Option<Instant>,
    state: Mutex<Progress>,
    wake: Condvar,
}

/// An operation-specific interrupt handle that can run without the session lock.
pub(crate) type Interrupt = Box<dyn Fn() -> Result<(), String> + Send>;

#[derive(Default)]
struct Progress {
    interrupt: Option<Interrupt>,
    finished: bool,
    reason: Option<StopReason>,
}

#[derive(Clone, Copy)]
enum StopReason {
    Cancelled,
    Timeout,
}

pub struct Job {
    owner: Arc<Queries>,
    running: Arc<Running>,
    worker: Option<JoinHandle<()>>,
}

impl Queries {
    // Transfers have no wall-clock deadline. Per-I/O timeouts belong to the driver.
    pub(crate) fn begin(
        self: &Arc<Self>,
        id: String,
        timeout: Option<Duration>,
    ) -> Result<Job, DatabaseError> {
        let mut active = self.active.lock().map_err(|error| error.to_string())?;
        if active.is_some() {
            return Err(DatabaseError::Busy);
        }
        let running = Arc::new(Running {
            cancelled: AtomicBool::new(false),
            deadline: timeout.and_then(|duration| Instant::now().checked_add(duration)),
            state: Mutex::default(),
            wake: Condvar::new(),
        });
        let watched = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("query-cancellation".into())
            .spawn(move || watch(watched))
            .map_err(|error| error.to_string())?;
        *active = Some((id, Arc::clone(&running)));
        Ok(Job {
            owner: Arc::clone(self),
            running,
            worker: Some(worker),
        })
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let active = self.active.lock().map_err(|error| error.to_string())?;
        if let Some((_, running)) = active.as_ref().filter(|(active_id, _)| active_id == id) {
            let mut progress = running.state.lock().map_err(|error| error.to_string())?;
            if !progress.finished {
                running.cancelled.store(true, Ordering::Relaxed);
                progress.reason.get_or_insert(StopReason::Cancelled);
                running.wake.notify_all();
            }
        }
        Ok(())
    }
}

impl Job {
    pub(crate) fn cancellation(&self) -> &AtomicBool {
        &self.running.cancelled
    }

    pub(crate) fn attach(&self, interrupt: Interrupt) -> Result<(), DatabaseError> {
        let mut progress = self
            .running
            .state
            .lock()
            .map_err(|error| error.to_string())?;
        // The worker may not have been scheduled yet when the queue deadline expires.
        if self.running.deadline.is_some_and(|d| Instant::now() >= d) {
            progress.reason.get_or_insert(StopReason::Timeout);
        }
        if let Some(reason) = progress.reason {
            return Err(reason.into());
        }
        progress.interrupt = Some(interrupt);
        self.running.wake.notify_all();
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), DatabaseError> {
        let reason = {
            let mut progress = self
                .running
                .state
                .lock()
                .map_err(|error| error.to_string())?;
            progress.finished = true;
            self.running.wake.notify_all();
            progress.reason
        };
        self.stop_worker();
        reason.map_or(Ok(()), |reason| Err(reason.into()))
    }

    fn stop_worker(&mut self) {
        if let Ok(mut progress) = self.running.state.lock() {
            progress.finished = true;
            self.running.wake.notify_all();
        }
        // Join before releasing the console mutex so a late interrupt cannot
        // target the next query on the same connection.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Ok(mut active) = self.owner.active.lock()
            && active
                .as_ref()
                .is_some_and(|(_, running)| Arc::ptr_eq(running, &self.running))
        {
            *active = None;
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl From<StopReason> for DatabaseError {
    fn from(reason: StopReason) -> Self {
        match reason {
            StopReason::Cancelled => Self::Cancelled,
            StopReason::Timeout => Self::Timeout,
        }
    }
}

fn watch(running: Arc<Running>) {
    let deadline = running.deadline;
    loop {
        let Ok(mut progress) = running.state.lock() else {
            return;
        };
        if progress.finished {
            return;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            running.cancelled.store(true, Ordering::Relaxed);
            progress.reason.get_or_insert(StopReason::Timeout);
        }
        if progress.reason.is_some() {
            let Some(interrupt) = progress.interrupt.take() else {
                // Cancellation won the race with attach. The job cannot start.
                return;
            };
            loop {
                drop(progress);
                crate::diagnostics::cancellation(interrupt().is_ok());
                // Transfers also poll the flag. Do not interrupt an import rollback.
                if deadline.is_none() {
                    return;
                }
                let Ok(guard) = running.state.lock() else {
                    return;
                };
                let Ok((guard, _)) =
                    running
                        .wake
                        .wait_timeout_while(guard, Duration::from_millis(50), |p| !p.finished)
                else {
                    return;
                };
                if guard.finished {
                    return;
                }
                progress = guard;
            }
        } else if let Some(deadline) = deadline {
            if running
                .wake
                .wait_timeout(progress, deadline.saturating_duration_since(Instant::now()))
                .is_err()
            {
                return;
            }
        } else if running.wake.wait(progress).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cancellation_invokes_the_attached_interrupt_without_the_console_lock() {
        let queries = Arc::new(Queries::default());
        let (send, receive) = mpsc::channel();
        let job = queries
            .begin("first".into(), Some(Duration::from_secs(10)))
            .unwrap();
        job.attach(Box::new(move || {
            send.send(42).unwrap();
            Ok(())
        }))
        .unwrap();
        queries.cancel("stale-id").unwrap();
        assert!(receive.try_recv().is_err());
        queries.cancel("first").unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(1)).unwrap(), 42);
        assert!(matches!(job.finish(), Err(DatabaseError::Cancelled)));
    }

    #[test]
    fn deadline_requests_server_cancellation_without_user_input() {
        let queries = Arc::new(Queries::default());
        let (send, receive) = mpsc::channel();
        let job = queries
            .begin("timeout".into(), Some(Duration::from_millis(20)))
            .unwrap();
        job.attach(Box::new(move || {
            send.send(7).unwrap();
            Ok(())
        }))
        .unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(1)).unwrap(), 7);
        assert!(job.cancellation().load(Ordering::Relaxed));
        assert!(matches!(job.finish(), Err(DatabaseError::Timeout)));
    }

    #[test]
    fn expired_queue_deadline_never_starts_a_query() {
        let slot = Arc::new(Queries::default());
        let job = slot.begin("expired".into(), Some(Duration::ZERO)).unwrap();
        assert!(matches!(
            job.attach(Box::new(|| panic!("must not interrupt"))),
            Err(DatabaseError::Timeout)
        ));
    }

    #[test]
    fn transfer_cancellation_does_not_hold_the_slot_during_network_io() {
        let slot = Arc::new(Queries::default());
        let (started, wait) = mpsc::channel();
        let (finish, release) = mpsc::channel();
        let job = slot.begin("transfer".into(), None).unwrap();
        job.attach(Box::new(move || {
            started.send(42).unwrap();
            release.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(())
        }))
        .unwrap();
        slot.cancel("transfer").unwrap();
        assert_eq!(wait.recv_timeout(Duration::from_secs(1)).unwrap(), 42);
        assert!(slot.active.try_lock().is_ok());
        finish.send(()).unwrap();
        assert!(matches!(job.finish(), Err(DatabaseError::Cancelled)));
        assert!(wait.try_recv().is_err());
    }

    #[test]
    fn cancellation_before_attachment_prevents_execution() {
        let queries = Arc::new(Queries::default());
        let job = queries
            .begin("early".into(), Some(Duration::from_secs(10)))
            .unwrap();
        queries.cancel("early").unwrap();
        assert!(
            job.attach(Box::new(|| panic!("must not interrupt")))
                .is_err()
        );
        drop(job);
        let next = queries
            .begin("next".into(), Some(Duration::from_secs(10)))
            .unwrap();
        next.attach(Box::new(|| panic!("must not interrupt")))
            .unwrap();
        next.finish().unwrap();
    }
}
