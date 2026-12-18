//! Pending CDP request registry and cancellation-safe guards.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use tracing::warn;

use crate::browser::cdp::error::CdpError;
use crate::browser::cdp::protocol::CdpResponse;

#[derive(Debug)]
struct PendingEntry {
    token: u64,
    tx: oneshot::Sender<Result<CdpResponse, CdpError>>,
}

#[derive(Debug, Default)]
struct PendingState {
    closed: bool,
    next_token: u64,
    entries: HashMap<u64, PendingEntry>,
}

/// Thread-safe registry of in-flight CDP requests keyed by request ID.
#[derive(Debug, Clone, Default)]
pub struct PendingRequests {
    inner: Arc<Mutex<PendingState>>,
}

impl PendingRequests {
    /// Creates an empty pending-request registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a pending request for `id` before sending the command.
    ///
    /// Returns [`CdpError::DispatcherClosed`] if the dispatcher is closed, or
    /// [`CdpError::DuplicateRequestId`] if `id` is already registered.
    pub fn register(&self, id: u64) -> Result<PendingRequestGuard, CdpError> {
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if state.closed {
            return Err(CdpError::DispatcherClosed);
        }

        if state.entries.contains_key(&id) {
            return Err(CdpError::DuplicateRequestId(id));
        }

        let token = state.next_token;
        state.next_token = state.next_token.wrapping_add(1);

        let (tx, rx) = oneshot::channel();
        state.entries.insert(id, PendingEntry { token, tx });

        Ok(PendingRequestGuard {
            id,
            token,
            rx: Some(rx),
            inner: Arc::clone(&self.inner),
        })
    }

    /// Resolves a pending request with an incoming [`CdpResponse`].
    ///
    /// Returns `true` if a matching pending request was found, or `false` if
    /// the response ID was unknown or already cancelled.
    pub fn resolve(&self, response: CdpResponse) -> bool {
        let entry = {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.entries.remove(&response.id)
        };

        let Some(entry) = entry else {
            warn!(
                id = response.id,
                "received CDP response for unknown or cancelled request ID"
            );
            return false;
        };

        let outcome = if let Some(err_payload) = response.error {
            Err(CdpError::CdpProtocolError(err_payload))
        } else {
            Ok(response)
        };

        let _ = entry.tx.send(outcome);
        true
    }

    /// Marks the registry closed and fails all pending requests.
    pub fn close_all(&self) {
        let drained: Vec<_> = {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.closed = true;
            state.entries.drain().map(|(_, entry)| entry.tx).collect()
        };

        for tx in drained {
            let _ = tx.send(Err(CdpError::DispatcherClosed));
        }
    }

    /// Returns the number of currently pending requests.
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .len()
    }

    /// Returns `true` if there are no pending requests.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Guard representing a registered pending CDP request.
///
/// If dropped before [`PendingRequestGuard::wait`] completes, the request ID
/// is automatically removed from the registry to prevent leaks.
#[derive(Debug)]
pub struct PendingRequestGuard {
    id: u64,
    token: u64,
    rx: Option<oneshot::Receiver<Result<CdpResponse, CdpError>>>,
    inner: Arc<Mutex<PendingState>>,
}

impl PendingRequestGuard {
    /// Returns the request ID associated with this guard.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Awaits the matching [`CdpResponse`] or [`CdpError`].
    pub async fn wait(mut self) -> Result<CdpResponse, CdpError> {
        let rx = self.rx.take().ok_or(CdpError::ResponseChannelDropped)?;
        match rx.await {
            Ok(result) => result,
            Err(_) => Err(CdpError::ResponseChannelDropped),
        }
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        // Only clean up if `wait()` was not called, and only if the registry
        // still holds this exact registration (matching both `id` and `token`).
        if self.rx.is_some() {
            let mut state = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = state.entries.get(&self.id) {
                if entry.token == self.token {
                    state.entries.remove(&self.id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn stale_guard_drop_does_not_remove_reused_request_id() {
        let registry = PendingRequests::new();

        // 1. Register request ID 42.
        let guard1 = registry.register(42).expect("first register");
        assert_eq!(registry.len(), 1);

        // 2. Resolve request ID 42.
        let resolved = registry.resolve(CdpResponse {
            id: 42,
            result: Some(json!({ "seq": 1 })),
            error: None,
            session_id: None,
        });
        assert!(resolved);
        assert_eq!(registry.len(), 0);

        // 3. Register request ID 42 again.
        let guard2 = registry.register(42).expect("second register");
        assert_eq!(registry.len(), 1);

        // 4. Drop the original stale guard.
        drop(guard1);

        // 5. Verify the second registration remains intact and receives its response.
        assert_eq!(registry.len(), 1);
        let resolved2 = registry.resolve(CdpResponse {
            id: 42,
            result: Some(json!({ "seq": 2 })),
            error: None,
            session_id: None,
        });
        assert!(resolved2);

        let resp2 = guard2.wait().await.expect("second waiter should succeed");
        assert_eq!(resp2.result.expect("result")["seq"], 2);
        assert_eq!(registry.len(), 0);
    }
}
