//! Asynchronous CDP event dispatcher with bounded per-subscriber channels.
//!
//! Overflow policy: **drop-newest-on-full** (`try_send`). A slow subscriber
//! whose bounded channel is full drops incoming events with a warning log
//! rather than blocking the WebSocket receive loop or other subscribers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tracing::{trace, warn};

use crate::browser::cdp::error::CdpError;
use crate::browser::cdp::protocol::CdpEvent;

/// Default bounded channel capacity per event subscriber.
pub const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
enum EventFilter {
    All,
    Method(String),
}

impl EventFilter {
    fn matches(&self, method: &str) -> bool {
        match self {
            Self::All => true,
            Self::Method(target) => target == method,
        }
    }
}

#[derive(Debug)]
struct SubscriberEntry {
    filter: EventFilter,
    tx: mpsc::Sender<CdpEvent>,
}

#[derive(Debug, Default)]
struct EventState {
    closed: bool,
    next_id: u64,
    subscribers: HashMap<u64, SubscriberEntry>,
}

/// Thread-safe CDP event dispatcher that fans out [`CdpEvent`]s to
/// bounded subscriber channels.
#[derive(Debug, Clone)]
pub struct CdpEventDispatcher {
    capacity: usize,
    inner: Arc<Mutex<EventState>>,
}

impl Default for CdpEventDispatcher {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_CHANNEL_CAPACITY)
    }
}

impl CdpEventDispatcher {
    /// Creates a new event dispatcher with the given per-subscriber channel capacity.
    ///
    /// A capacity of `0` is clamped to `1`.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: Arc::new(Mutex::new(EventState::default())),
        }
    }

    /// Subscribes to all incoming CDP events.
    pub fn subscribe_all(&self) -> Result<EventSubscription, CdpError> {
        self.subscribe(EventFilter::All)
    }

    /// Subscribes to CDP events matching `method` (e.g., `"Page.loadEventFired"`).
    pub fn subscribe_method(
        &self,
        method: impl Into<String>,
    ) -> Result<EventSubscription, CdpError> {
        self.subscribe(EventFilter::Method(method.into()))
    }

    fn subscribe(&self, filter: EventFilter) -> Result<EventSubscription, CdpError> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if state.closed {
            return Err(CdpError::DispatcherClosed);
        }

        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);

        let (tx, rx) = mpsc::channel(self.capacity);
        state.subscribers.insert(id, SubscriberEntry { filter, tx });

        Ok(EventSubscription {
            id,
            rx,
            inner: Arc::clone(&self.inner),
        })
    }

    /// Dispatches an incoming [`CdpEvent`] to all matching subscribers.
    ///
    /// Never blocks: slow subscribers with full queues drop the event, and
    /// disconnected subscribers are cleaned up automatically.
    pub fn dispatch(&self, event: CdpEvent) {
        let targets: Vec<(u64, mpsc::Sender<CdpEvent>)> = {
            let state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            if state.closed {
                return;
            }

            state
                .subscribers
                .iter()
                .filter(|(_, entry)| entry.filter.matches(&event.method))
                .map(|(id, entry)| (*id, entry.tx.clone()))
                .collect()
        };

        let mut dead_ids = Vec::new();

        for (id, tx) in targets {
            match tx.try_send(event.clone()) {
                Ok(()) => {
                    trace!(subscriber_id = id, method = %event.method, "dispatched CDP event");
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    warn!(
                        subscriber_id = id,
                        method = %event.method,
                        "event subscriber queue full, dropping event"
                    );
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    dead_ids.push(id);
                }
            }
        }

        if !dead_ids.is_empty() {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in dead_ids {
                state.subscribers.remove(&id);
            }
        }
    }

    /// Marks the dispatcher closed and drops all subscriber senders.
    pub fn close_all(&self) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        state.subscribers.clear();
    }

    /// Returns the number of active subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .subscribers
            .len()
    }
}

/// Handle for receiving subscribed [`CdpEvent`]s.
///
/// Dropping this handle automatically unsubscribes and cleans up its entry.
#[derive(Debug)]
pub struct EventSubscription {
    id: u64,
    rx: mpsc::Receiver<CdpEvent>,
    inner: Arc<Mutex<EventState>>,
}

impl EventSubscription {
    /// Receives the next matching [`CdpEvent`], or `None` if the dispatcher closed.
    pub async fn recv(&mut self) -> Option<CdpEvent> {
        self.rx.recv().await
    }

    /// Attempts to receive the next matching [`CdpEvent`] without waiting.
    pub fn try_recv(&mut self) -> Result<CdpEvent, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    /// Explicitly unsubscribes by dropping this subscription.
    pub fn unsubscribe(self) {
        drop(self);
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.subscribers.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_event(method: &str, session_id: Option<&str>, seq: u64) -> CdpEvent {
        CdpEvent {
            method: method.to_string(),
            params: Some(json!({ "seq": seq })),
            session_id: session_id.map(ToString::to_string),
        }
    }

    #[tokio::test]
    async fn subscribe_all_and_specific_method_routing() {
        let dispatcher = CdpEventDispatcher::default();
        let mut all_sub = dispatcher.subscribe_all().expect("sub all");
        let mut page_sub = dispatcher
            .subscribe_method("Page.loadEventFired")
            .expect("sub page");

        dispatcher.dispatch(make_event("Page.loadEventFired", None, 1));
        dispatcher.dispatch(make_event("Network.requestWillBeSent", None, 2));

        let e1 = all_sub.recv().await.expect("all 1");
        let e2 = all_sub.recv().await.expect("all 2");
        assert_eq!(e1.method, "Page.loadEventFired");
        assert_eq!(e2.method, "Network.requestWillBeSent");

        let p1 = page_sub.recv().await.expect("page 1");
        assert_eq!(p1.method, "Page.loadEventFired");
        assert!(page_sub.try_recv().is_err());
    }

    #[tokio::test]
    async fn multiple_subscribers_receive_same_event_and_preserve_session_id() {
        let dispatcher = CdpEventDispatcher::default();
        let mut sub1 = dispatcher
            .subscribe_method("Runtime.consoleAPICalled")
            .expect("sub1");
        let mut sub2 = dispatcher
            .subscribe_method("Runtime.consoleAPICalled")
            .expect("sub2");

        dispatcher.dispatch(make_event("Runtime.consoleAPICalled", Some("sess-7"), 1));

        let r1 = sub1.recv().await.expect("r1");
        let r2 = sub2.recv().await.expect("r2");
        assert_eq!(r1.session_id.as_deref(), Some("sess-7"));
        assert_eq!(r2.session_id.as_deref(), Some("sess-7"));
    }

    #[tokio::test]
    async fn preserves_event_ordering_per_subscriber() {
        let dispatcher = CdpEventDispatcher::default();
        let mut sub = dispatcher.subscribe_all().expect("sub");

        for seq in 1..=5 {
            dispatcher.dispatch(make_event("Page.frameNavigated", None, seq));
        }

        for expected in 1..=5 {
            let evt = sub.recv().await.expect("evt");
            assert_eq!(evt.params.expect("params")["seq"], expected);
        }
    }

    #[tokio::test]
    async fn unsubscription_and_cleanup() {
        let dispatcher = CdpEventDispatcher::default();
        let sub1 = dispatcher.subscribe_all().expect("sub1");
        let _sub2 = dispatcher.subscribe_all().expect("sub2");
        assert_eq!(dispatcher.subscriber_count(), 2);

        sub1.unsubscribe();
        assert_eq!(dispatcher.subscriber_count(), 1);
    }

    #[tokio::test]
    async fn slow_subscriber_overflow_does_not_block_others() {
        let dispatcher = CdpEventDispatcher::new(2);
        let mut slow_sub = dispatcher.subscribe_all().expect("slow");
        let mut fast_sub = dispatcher.subscribe_all().expect("fast");

        // Dispatch 4 events; slow_sub capacity is 2, so 3 and 4 are dropped for slow_sub.
        for seq in 1..=4 {
            dispatcher.dispatch(make_event("Log.entryAdded", None, seq));
        }

        assert_eq!(slow_sub.recv().await.unwrap().params.unwrap()["seq"], 1);
        assert_eq!(slow_sub.recv().await.unwrap().params.unwrap()["seq"], 2);
        assert!(slow_sub.try_recv().is_err());

        // Drain fast_sub (all 2 fit, and slow_sub never blocked dispatch).
        assert_eq!(fast_sub.recv().await.unwrap().params.unwrap()["seq"], 1);
        assert_eq!(fast_sub.recv().await.unwrap().params.unwrap()["seq"], 2);
    }

    #[tokio::test]
    async fn unknown_event_methods_and_shutdown() {
        let dispatcher = CdpEventDispatcher::default();
        // Dispatching when no subscriber matches is a safe no-op.
        dispatcher.dispatch(make_event("Unknown.customEvent", None, 1));

        let mut sub = dispatcher.subscribe_all().expect("sub");
        dispatcher.close_all();

        assert_eq!(dispatcher.subscriber_count(), 0);
        assert!(sub.recv().await.is_none());
        assert!(matches!(
            dispatcher.subscribe_all(),
            Err(CdpError::DispatcherClosed)
        ));
    }
}
