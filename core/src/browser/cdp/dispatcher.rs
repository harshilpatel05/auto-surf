//! Asynchronous CDP response dispatcher.

use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::{debug, trace, warn};

use crate::browser::cdp::error::CdpError;
use crate::browser::cdp::event::CdpEventDispatcher;
use crate::browser::cdp::pending::{PendingRequestGuard, PendingRequests};
use crate::browser::cdp::protocol::{parse_message, CdpMessage};
use crate::browser::cdp::transport::WebSocketTransport;

/// Background dispatcher that continuously reads from [`WebSocketTransport`]
/// and routes CDP responses to their matching [`PendingRequestGuard`]s.
///
/// Unsolicited CDP events are ignored (full event dispatching belongs to Task 7).
#[derive(Debug)]
pub struct CdpResponseDispatcher {
    pending: PendingRequests,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl CdpResponseDispatcher {
    /// Starts the response dispatcher, taking ownership of `transport`
    /// in a dedicated background Tokio task.
    pub fn start(transport: WebSocketTransport) -> Self {
        Self::start_internal(transport, None)
    }

    /// Starts the response dispatcher with an attached [`CdpEventDispatcher`]
    /// sharing the same WebSocket receive loop.
    pub fn start_with_events(transport: WebSocketTransport, events: CdpEventDispatcher) -> Self {
        Self::start_internal(transport, Some(events))
    }

    fn start_internal(
        mut transport: WebSocketTransport,
        events: Option<CdpEventDispatcher>,
    ) -> Self {
        let pending = PendingRequests::new();
        let pending_clone = pending.clone();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        debug!("CDP response dispatcher shutting down");
                        let _ = transport.close().await;
                        pending_clone.close_all();
                        if let Some(ref evt_dispatcher) = events {
                            evt_dispatcher.close_all();
                        }
                        break;
                    }
                    recv = transport.receive_text() => {
                        match recv {
                            Ok(Some(text)) => {
                                match parse_message(&text) {
                                    Ok(CdpMessage::Response(resp)) => {
                                        pending_clone.resolve(resp);
                                    }
                                    Ok(CdpMessage::Event(evt)) => {
                                        if let Some(ref evt_dispatcher) = events {
                                            evt_dispatcher.dispatch(evt);
                                        } else {
                                            trace!(method = %evt.method, "ignoring CDP event in response dispatcher");
                                        }
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "ignoring invalid CDP protocol message");
                                    }
                                }
                            }
                            Ok(None) => {
                                debug!("CDP WebSocket closed by remote peer");
                                pending_clone.close_all();
                                if let Some(ref evt_dispatcher) = events {
                                    evt_dispatcher.close_all();
                                }
                                break;
                            }
                            Err(err) => {
                                warn!(error = %err, "CDP WebSocket receive error");
                                pending_clone.close_all();
                                if let Some(ref evt_dispatcher) = events {
                                    evt_dispatcher.close_all();
                                }
                                break;
                            }
                        }
                    }
                }
            }
        });

        Self {
            pending,
            shutdown_tx: Some(shutdown_tx),
            task,
        }
    }

    /// Registers a pending request ID before sending the command.
    pub fn register(&self, id: u64) -> Result<PendingRequestGuard, CdpError> {
        self.pending.register(id)
    }

    /// Returns the number of currently pending requests.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Gracefully shuts down the dispatcher, closes the WebSocket transport,
    /// and fails any remaining pending requests.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.task.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;

    async fn spawn_mock_ws_server() -> (u16, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock ws server");
        let port = listener.local_addr().expect("local_addr").port();
        (port, listener)
    }

    #[tokio::test]
    async fn routes_response_by_request_id() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            ws.send(Message::Text(r#"{"id":1,"result":{"ok":true}}"#.into()))
                .await
                .expect("send");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let guard = dispatcher.register(1).expect("register");
        let resp = guard.wait().await.expect("wait");
        assert_eq!(resp.id, 1);
        assert_eq!(resp.result.expect("result")["ok"], true);
        assert_eq!(dispatcher.pending_count(), 0);

        dispatcher.shutdown().await;
        server.await.expect("server");
    }

    #[tokio::test]
    async fn concurrent_and_out_of_order_responses() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            // Send ID 3, then 1, then 2 (out of order).
            ws.send(Message::Text(r#"{"id":3,"result":{"n":3}}"#.into()))
                .await
                .expect("send 3");
            ws.send(Message::Text(r#"{"id":1,"result":{"n":1}}"#.into()))
                .await
                .expect("send 1");
            ws.send(Message::Text(r#"{"id":2,"result":{"n":2}}"#.into()))
                .await
                .expect("send 2");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let g1 = dispatcher.register(1).expect("reg 1");
        let g2 = dispatcher.register(2).expect("reg 2");
        let g3 = dispatcher.register(3).expect("reg 3");
        assert_eq!(dispatcher.pending_count(), 3);

        let (r1, r2, r3) = tokio::join!(g1.wait(), g2.wait(), g3.wait());
        assert_eq!(r1.expect("r1").result.expect("res")["n"], 1);
        assert_eq!(r2.expect("r2").result.expect("res")["n"], 2);
        assert_eq!(r3.expect("r3").result.expect("res")["n"], 3);
        assert_eq!(dispatcher.pending_count(), 0);

        dispatcher.shutdown().await;
        server.await.expect("server");
    }

    #[tokio::test]
    async fn delivers_cdp_error_response() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            ws.send(Message::Text(
                r#"{"id":5,"error":{"code":-32601,"message":"Method not found"}}"#.into(),
            ))
            .await
            .expect("send");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let guard = dispatcher.register(5).expect("register");
        let err = guard.wait().await.unwrap_err();
        match err {
            CdpError::CdpProtocolError(payload) => {
                assert_eq!(payload.code, -32601);
                assert_eq!(payload.message, "Method not found");
            }
            other => panic!("expected CdpProtocolError, got {other:?}"),
        }

        dispatcher.shutdown().await;
        server.await.expect("server");
    }

    #[tokio::test]
    async fn ignores_unknown_response_id_and_invalid_messages_and_events() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            // Unknown ID
            ws.send(Message::Text(r#"{"id":999,"result":{}}"#.into()))
                .await
                .expect("send unknown");
            // Invalid JSON
            ws.send(Message::Text("{bad json".into()))
                .await
                .expect("send bad json");
            // Event (must not be treated as response)
            ws.send(Message::Text(r#"{"method":"Page.loadEventFired"}"#.into()))
                .await
                .expect("send event");
            // Valid response for ID 10
            ws.send(Message::Text(r#"{"id":10,"result":{"done":true}}"#.into()))
                .await
                .expect("send valid");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let guard = dispatcher.register(10).expect("register");
        let resp = guard.wait().await.expect("wait");
        assert_eq!(resp.id, 10);
        assert_eq!(resp.result.expect("res")["done"], true);

        dispatcher.shutdown().await;
        server.await.expect("server");
    }

    #[tokio::test]
    async fn rejects_duplicate_pending_request_id() {
        let (port, listener) = spawn_mock_ws_server().await;
        let _server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ws = accept_async(stream).await.expect("handshake");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let _g1 = dispatcher.register(42).expect("first register");
        let err = dispatcher.register(42).unwrap_err();
        assert!(matches!(err, CdpError::DuplicateRequestId(42)));

        dispatcher.shutdown().await;
    }

    #[tokio::test]
    async fn remote_closure_notifies_all_pending_requests() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let _ = ws.close(None).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let g1 = dispatcher.register(1).expect("reg 1");
        let g2 = dispatcher.register(2).expect("reg 2");

        let (r1, r2) = tokio::join!(g1.wait(), g2.wait());
        assert!(matches!(r1, Err(CdpError::DispatcherClosed)));
        assert!(matches!(r2, Err(CdpError::DispatcherClosed)));

        dispatcher.shutdown().await;
        server.await.expect("server");
    }

    #[tokio::test]
    async fn cancellation_cleans_up_pending_entry() {
        let (port, listener) = spawn_mock_ws_server().await;
        let _server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ws = accept_async(stream).await.expect("handshake");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let guard = dispatcher.register(77).expect("register");
        assert_eq!(dispatcher.pending_count(), 1);
        drop(guard);
        assert_eq!(dispatcher.pending_count(), 0);

        // ID 77 can be registered again after cancellation.
        let _guard2 = dispatcher.register(77).expect("re-register");
        assert_eq!(dispatcher.pending_count(), 1);

        dispatcher.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_fails_pending_and_rejects_new_registrations() {
        let (port, listener) = spawn_mock_ws_server().await;
        let _server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ws = accept_async(stream).await.expect("handshake");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let dispatcher = CdpResponseDispatcher::start(transport);

        let guard = dispatcher.register(88).expect("register");
        dispatcher.shutdown().await;

        let err = guard.wait().await.unwrap_err();
        assert!(matches!(err, CdpError::DispatcherClosed));
    }

    #[tokio::test]
    async fn start_with_events_routes_events_and_not_responses() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("handshake");
            ws.send(Message::Text(r#"{"id":1,"result":{"ok":true}}"#.into()))
                .await
                .expect("send response");
            ws.send(Message::Text(
                r#"{"method":"Page.loadEventFired","params":{"timestamp":9.5}}"#.into(),
            ))
            .await
            .expect("send event");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });

        let transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        let events = CdpEventDispatcher::default();
        let mut sub = events.subscribe_all().expect("subscribe");
        let dispatcher = CdpResponseDispatcher::start_with_events(transport, events);

        let guard = dispatcher.register(1).expect("register");
        let resp = guard.wait().await.expect("wait");
        assert_eq!(resp.id, 1);

        let evt = sub.recv().await.expect("event");
        assert_eq!(evt.method, "Page.loadEventFired");
        assert!(sub.try_recv().is_err());

        dispatcher.shutdown().await;
        server.await.expect("server");
    }
}
