use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

thread_local! {
    static ACTIVE: std::cell::RefCell<std::sync::Weak<Mutex<&'static str>>> = const { std::cell::RefCell::new(std::sync::Weak::new()) };
}

pub(crate) const TOTAL: Duration = super::STOPGATE_FIRE_BUDGET;

pub(crate) struct LeadDeadline {
    cancel: Option<mpsc::Sender<()>>,
    read: Arc<Mutex<&'static str>>,
    started: std::time::Instant,
}

impl LeadDeadline {
    pub(crate) fn start() -> Self {
        if let Some(read) = ACTIVE.with(|cell| cell.borrow().upgrade()) {
            return Self {
                cancel: None,
                read,
                started: std::time::Instant::now(),
            };
        }
        Self::with_limit(TOTAL)
    }

    fn with_limit(limit: Duration) -> Self {
        let started = std::time::Instant::now();
        let expires = started + limit;
        let (cancel, receiver) = mpsc::channel();
        let read = Arc::new(Mutex::new("manifest"));
        ACTIVE.with(|cell| *cell.borrow_mut() = Arc::downgrade(&read));
        let current = Arc::clone(&read);
        std::thread::spawn(move || {
            if receiver.recv_timeout(expires.saturating_duration_since(std::time::Instant::now()))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                let read = current.lock().map(|r| *r).unwrap_or("unknown");
                let message = format!(
                    "lead checks unknown: timed out reading {read} (total bound {}s)",
                    TOTAL.as_secs()
                );
                eprintln!("{message}");
                println!("{}", super::lead_output("block", None, &message, 0, 0));
                // Returning from a worker would leave the stuck read running.
                // This is the hook process: terminate it and all its threads.
                let hook = std::env::args()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|args| args == ["hook", "stop"]);
                std::process::exit(if hook { 2 } else { 0 });
            }
        });
        Self {
            cancel: Some(cancel),
            read,
            started,
        }
    }

    pub(crate) fn mark(&self, name: &'static str) {
        let previous = self
            .read
            .lock()
            .map(|mut read| std::mem::replace(&mut *read, name))
            .unwrap_or("unknown");
        eprintln!(
            "lead checks: completed {previous} at {}ms; starting {name}",
            self.started.elapsed().as_millis()
        );
    }
}

impl Drop for LeadDeadline {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.send(()).unwrap_or_default();
            ACTIVE.with(|cell| *cell.borrow_mut() = std::sync::Weak::new());
        }
    }
}

#[cfg(test)]
#[path = "lead_deadline_tests.rs"]
mod tests;
