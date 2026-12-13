use mysql::{Conn, Opts};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Tasks {
    active: Mutex<Option<ActiveTask>>,
}
struct ActiveTask {
    id: String,
    cancel: Arc<AtomicBool>,
    options: Opts,
    connection_id: u32,
}
pub struct Job {
    pub cancel: Arc<AtomicBool>,
    tasks: Arc<Tasks>,
    id: String,
}
impl Tasks {
    pub(crate) fn begin(self: &Arc<Self>, id: String, options: Opts) -> Result<Job, String> {
        let mut active = self.active.lock().map_err(|e| e.to_string())?;
        if active.is_some() {
            return Err("Another CSV transfer is running".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *active = Some(ActiveTask {
            id: id.clone(),
            cancel: cancel.clone(),
            options,
            connection_id: 0,
        });
        Ok(Job {
            cancel,
            tasks: self.clone(),
            id,
        })
    }
    pub fn cancel(&self, id: &str) {
        self.cancel_with(id, |options, connection_id| {
            let _ = crate::query::control::kill_query(options, connection_id);
        });
    }

    pub(super) fn cancel_with(&self, id: &str, kill: impl FnOnce(Opts, u32)) {
        if let Ok(active) = self.active.lock()
            && let Some(task) = active.as_ref().filter(|task| task.id == id)
        {
            task.cancel.store(true, Ordering::Relaxed);
            if task.connection_id != 0 {
                kill(task.options.clone(), task.connection_id);
            }
        }
    }
}
impl Job {
    pub fn attach(&self, conn: &Conn) {
        if let Ok(mut active) = self.tasks.active.lock()
            && let Some(task) = active.as_mut().filter(|task| task.id == self.id)
        {
            task.connection_id = conn.connection_id();
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut active) = self.tasks.active.lock()
            && active.as_ref().is_some_and(|task| task.id == self.id)
        {
            *active = None;
        }
    }
}
