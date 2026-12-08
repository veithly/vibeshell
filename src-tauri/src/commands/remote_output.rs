//! Ownership of daemon output streams. One stream per window/session mount;
//! an old React cleanup must never cancel its replacement's subscription.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

#[derive(Default)]
pub(super) struct RemoteOutputs(Mutex<HashMap<(String, String), Subscription>>);

struct Subscription {
    id: String,
    cancelled: Arc<AtomicBool>,
}

impl RemoteOutputs {
    pub(super) fn begin(&self, window: &str, session: &str, id: &str) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let previous = self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(
            (window.into(), session.into()),
            Subscription {
                id: id.into(),
                cancelled: cancelled.clone(),
            },
        );
        if let Some(previous) = previous {
            previous.cancelled.store(true, Ordering::Release);
        }
        cancelled
    }

    pub(super) fn end(&self, window: &str, session: &str, id: &str) {
        let mut subscriptions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = (window.into(), session.into());
        if subscriptions.get(&key).is_some_and(|entry| entry.id == id) {
            if let Some(entry) = subscriptions.remove(&key) {
                entry.cancelled.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn close_window(&self, window: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(label, _), entry| {
                if label == window {
                    entry.cancelled.store(true, Ordering::Release);
                    false
                } else {
                    true
                }
            });
    }
}

impl Drop for RemoteOutputs {
    fn drop(&mut self) {
        for entry in self.0.get_mut().unwrap_or_else(|e| e.into_inner()).values() {
            entry.cancelled.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_cleanup_does_not_cancel_replacement_or_another_window() {
        let streams = RemoteOutputs::default();
        let old = streams.begin("main", "session", "old");
        let child = streams.begin("detach-1", "session", "child");
        let new = streams.begin("main", "session", "new");
        assert!(old.load(Ordering::Acquire));
        streams.end("main", "session", "old");
        assert!(!new.load(Ordering::Acquire));
        assert!(!child.load(Ordering::Acquire));
        streams.end("main", "session", "new");
        assert!(new.load(Ordering::Acquire));
        assert!(!child.load(Ordering::Acquire));
    }

    #[test]
    fn closing_window_cancels_only_its_streams() {
        let streams = RemoteOutputs::default();
        let first = streams.begin("main", "one", "a");
        let second = streams.begin("main", "two", "b");
        let child = streams.begin("detach-1", "one", "c");
        streams.close_window("main");
        assert!(first.load(Ordering::Acquire) && second.load(Ordering::Acquire));
        assert!(!child.load(Ordering::Acquire));
        drop(streams);
        assert!(child.load(Ordering::Acquire));
    }
}
