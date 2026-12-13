use mysql::prelude::Queryable;
use mysql::{Conn, Opts, OptsBuilder};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Queries {
    active: Mutex<Option<(String, Arc<Running>)>>,
}

struct Running {
    state: Mutex<Progress>,
    wake: Condvar,
}

#[derive(Default)]
struct Progress {
    connection_id: Option<u32>,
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
    pub fn begin(self: &Arc<Self>, id: String, options: Opts) -> Result<Job, String> {
        let timeout = options
            .get_read_timeout()
            .copied()
            .unwrap_or(Duration::from_secs(30));
        self.begin_with(id, timeout, move |connection_id| {
            // This connection never waits for the console's connection mutex.
            let options = OptsBuilder::from_opts(options.clone())
                .db_name(None::<String>)
                .init(Vec::<String>::new())
                .tcp_connect_timeout(Some(Duration::from_secs(3)))
                .read_timeout(Some(Duration::from_secs(3)))
                .write_timeout(Some(Duration::from_secs(3)));
            let mut control = Conn::new(options).map_err(|error| error.to_string())?;
            control
                .query_drop(format!("KILL QUERY {connection_id}"))
                .map_err(|error| error.to_string())
        })
    }

    fn begin_with(
        self: &Arc<Self>,
        id: String,
        timeout: Duration,
        kill: impl Fn(u32) -> Result<(), String> + Send + 'static,
    ) -> Result<Job, String> {
        let mut active = self.active.lock().map_err(|error| error.to_string())?;
        if active.is_some() {
            return Err("Another console query is running".into());
        }
        let running = Arc::new(Running {
            state: Mutex::default(),
            wake: Condvar::new(),
        });
        let watched = Arc::clone(&running);
        let worker = thread::Builder::new()
            .name("query-cancellation".into())
            .spawn(move || watch(watched, timeout, kill))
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
                progress.reason.get_or_insert(StopReason::Cancelled);
                running.wake.notify_all();
            }
        }
        Ok(())
    }
}

impl Job {
    pub fn attach(&self, connection_id: u32) -> Result<(), String> {
        let mut progress = self
            .running
            .state
            .lock()
            .map_err(|error| error.to_string())?;
        if let Some(reason) = progress.reason {
            return Err(message(reason).into());
        }
        progress.connection_id = Some(connection_id);
        self.running.wake.notify_all();
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), String> {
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
        reason.map_or(Ok(()), |reason| Err(message(reason).into()))
    }

    fn stop_worker(&mut self) {
        if let Ok(mut progress) = self.running.state.lock() {
            progress.finished = true;
            self.running.wake.notify_all();
        }
        // Join before releasing the console mutex, so a late KILL cannot target
        // the next query on the same MySQL session.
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

fn message(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Cancelled => {
            "Query cancelled. Earlier statements in a batch may already have completed."
        }
        StopReason::Timeout => {
            "Query exceeded the configured timeout. Earlier statements in a batch may already have completed."
        }
    }
}

fn watch(running: Arc<Running>, timeout: Duration, kill: impl Fn(u32) -> Result<(), String>) {
    let deadline = Instant::now() + timeout;
    loop {
        let Ok(mut progress) = running.state.lock() else {
            return;
        };
        if progress.finished {
            return;
        }
        if Instant::now() >= deadline {
            progress.reason.get_or_insert(StopReason::Timeout);
        }
        if progress.reason.is_some() {
            if let Some(connection_id) = progress.connection_id {
                drop(progress);
                let _ = kill(connection_id);
                let Ok(progress) = running.state.lock() else {
                    return;
                };
                if running
                    .wake
                    .wait_timeout_while(progress, Duration::from_millis(50), |p| !p.finished)
                    .is_err()
                {
                    return;
                }
            } else if running
                .wake
                .wait_while(progress, |p| !p.finished && p.connection_id.is_none())
                .is_err()
            {
                return;
            }
        } else if running
            .wake
            .wait_timeout(progress, deadline.saturating_duration_since(Instant::now()))
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cancellation_uses_the_connection_id_without_the_console_lock() {
        let queries = Arc::new(Queries::default());
        let (send, receive) = mpsc::channel();
        let job = queries
            .begin_with("first".into(), Duration::from_secs(10), move |id| {
                send.send(id).unwrap();
                Ok(())
            })
            .unwrap();
        job.attach(42).unwrap();
        queries.cancel("stale-id").unwrap();
        assert!(receive.try_recv().is_err());
        queries.cancel("first").unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(1)).unwrap(), 42);
        assert!(job.finish().unwrap_err().contains("cancelled"));
    }

    #[test]
    fn deadline_requests_server_cancellation_without_user_input() {
        let queries = Arc::new(Queries::default());
        let (send, receive) = mpsc::channel();
        let job = queries
            .begin_with("timeout".into(), Duration::from_millis(20), move |id| {
                send.send(id).unwrap();
                Ok(())
            })
            .unwrap();
        job.attach(7).unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(1)).unwrap(), 7);
        assert!(job.finish().unwrap_err().contains("timeout"));
    }

    #[test]
    fn cancellation_before_attachment_prevents_execution() {
        let queries = Arc::new(Queries::default());
        let job = queries
            .begin_with("early".into(), Duration::from_secs(10), |_| {
                panic!("no query to kill")
            })
            .unwrap();
        queries.cancel("early").unwrap();
        assert!(job.attach(42).is_err());
        drop(job);
        let next = queries
            .begin_with("next".into(), Duration::from_secs(10), |_| {
                panic!("finished query must not be killed")
            })
            .unwrap();
        next.attach(42).unwrap();
        next.finish().unwrap();
    }

    #[test]
    fn cancellation_sends_kill_over_an_independent_mysql_connection() {
        use crate::test_support::{Server, ok, query};
        let (send, receive) = mpsc::channel();
        let server = Server::start(move |stream| {
            assert_eq!(query(stream), "KILL QUERY 42");
            ok(stream, 1, false);
            send.send(()).unwrap();
        });
        let queries = Arc::new(Queries::default());
        let job = queries
            .begin("query".into(), server.options.clone())
            .unwrap();
        job.attach(42).unwrap();
        queries.cancel("query").unwrap();
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(job.finish().is_err());
        server.finish();
    }
}
