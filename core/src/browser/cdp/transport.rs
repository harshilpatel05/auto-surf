//! Asynchronous WebSocket transport layer for CDP communication.

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use tracing::{debug, trace};

use crate::browser::cdp::error::CdpError;

/// Asynchronous WebSocket transport for sending and receiving raw text frames.
///
/// This layer handles only the WebSocket connection lifecycle and frame-level
/// Ping/Pong/Close semantics; it does not interpret CDP protocol messages.
#[derive(Debug)]
pub struct WebSocketTransport {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    closed: bool,
}

impl WebSocketTransport {
    /// Connects to a WebSocket endpoint at `ws_url`.
    pub async fn connect(ws_url: &str) -> Result<Self, CdpError> {
        debug!(ws_url, "connecting to CDP WebSocket");
        let (stream, _response) = connect_async(ws_url)
            .await
            .map_err(CdpError::WebSocketConnectFailed)?;

        debug!(ws_url, "CDP WebSocket connected");
        Ok(Self {
            stream,
            closed: false,
        })
    }

    /// Returns `true` if the transport has been closed.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Sends a UTF-8 text message over the WebSocket connection.
    pub async fn send_text(&mut self, text: impl Into<String>) -> Result<(), CdpError> {
        if self.closed {
            return Err(CdpError::WebSocketClosed);
        }

        let payload = text.into();
        trace!(len = payload.len(), "sending WebSocket text frame");
        self.stream
            .send(Message::Text(payload.into()))
            .await
            .map_err(|err| {
                self.closed = true;
                CdpError::WebSocketSendFailed(err)
            })
    }

    /// Receives the next UTF-8 text message from the WebSocket connection.
    ///
    /// Automatically responds to `Ping` frames with `Pong`, ignores `Pong` frames,
    /// and returns `Ok(None)` when the remote peer closes the connection.
    pub async fn receive_text(&mut self) -> Result<Option<String>, CdpError> {
        if self.closed {
            return Err(CdpError::WebSocketClosed);
        }

        loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    trace!(len = text.len(), "received WebSocket text frame");
                    return Ok(Some(text.to_string()));
                }
                Some(Ok(Message::Ping(payload))) => {
                    trace!("received WebSocket Ping, sending Pong");
                    self.stream
                        .send(Message::Pong(payload))
                        .await
                        .map_err(|err| {
                            self.closed = true;
                            CdpError::WebSocketSendFailed(err)
                        })?;
                }
                Some(Ok(Message::Pong(_))) => {
                    trace!("received WebSocket Pong");
                }
                Some(Ok(Message::Close(_))) | None => {
                    debug!("WebSocket closed by remote peer");
                    self.closed = true;
                    return Ok(None);
                }
                Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => {
                    trace!("ignoring non-text WebSocket frame");
                }
                Some(Err(err)) => {
                    self.closed = true;
                    return Err(CdpError::WebSocketReceiveFailed(err));
                }
            }
        }
    }

    /// Gracefully closes the WebSocket connection.
    pub async fn close(&mut self) -> Result<(), CdpError> {
        if self.closed {
            return Ok(());
        }

        self.closed = true;
        debug!("closing CDP WebSocket");
        match self.stream.close(None).await {
            Ok(()) => Ok(()),
            Err(tokio_tungstenite::tungstenite::Error::ConnectionClosed)
            | Err(tokio_tungstenite::tungstenite::Error::AlreadyClosed) => Ok(()),
            Err(err) => Err(CdpError::WebSocketSendFailed(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    use crate::browser::cdp::{discover_endpoint, DiscoveryConfig};
    use crate::browser::process::{ChromiumProcess, LaunchConfig};

    async fn spawn_mock_ws_server() -> (u16, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock ws server");
        let port = listener.local_addr().expect("local_addr").port();
        (port, listener)
    }

    #[tokio::test]
    async fn connect_and_graceful_close() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");
            let msg = ws.next().await;
            assert!(matches!(msg, Some(Ok(Message::Close(_))) | None));
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        assert!(!transport.is_closed());

        transport.close().await.expect("close");
        assert!(transport.is_closed());

        // Subsequent operations must fail with WebSocketClosed.
        assert!(matches!(
            transport.send_text("hello").await,
            Err(CdpError::WebSocketClosed)
        ));
        assert!(matches!(
            transport.receive_text().await,
            Err(CdpError::WebSocketClosed)
        ));

        server.await.expect("server task");
    }

    #[tokio::test]
    async fn send_and_receive_text_messages() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");

            let received = ws.next().await.expect("frame").expect("ok");
            assert_eq!(received.into_text().unwrap(), "ping-from-client");

            ws.send(Message::Text("pong-from-server".into()))
                .await
                .expect("send");
            let _ = ws.close(None).await;
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        transport
            .send_text("ping-from-client")
            .await
            .expect("send_text");

        let reply = transport.receive_text().await.expect("receive_text");
        assert_eq!(reply.as_deref(), Some("pong-from-server"));

        transport.close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn handles_ping_pong_frames() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");

            ws.send(Message::Ping(vec![1, 2, 3].into()))
                .await
                .expect("send ping");

            let pong = ws.next().await.expect("pong").expect("ok");
            assert_eq!(pong, Message::Pong(vec![1, 2, 3].into()));

            ws.send(Message::Text("after-ping".into()))
                .await
                .expect("send text");
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        let msg = transport.receive_text().await.expect("receive_text");
        assert_eq!(msg.as_deref(), Some("after-ping"));

        transport.close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn remote_disconnection_returns_none() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");
            let _ = ws.close(None).await;
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        let msg = transport.receive_text().await.expect("receive_text");
        assert_eq!(msg, None);
        assert!(transport.is_closed());

        server.await.expect("server task");
    }

    #[tokio::test]
    async fn connection_failure_returns_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let unbound_port = listener.local_addr().expect("addr").port();
        drop(listener);

        let err = WebSocketTransport::connect(&format!("ws://127.0.0.1:{unbound_port}"))
            .await
            .unwrap_err();
        assert!(matches!(err, CdpError::WebSocketConnectFailed(_)));
    }

    fn find_test_browser() -> Option<PathBuf> {
        if let Ok(path) = std::env::var("AUTO_SURF_CHROMIUM_PATH") {
            let p = PathBuf::from(path);
            if p.is_file() {
                return Some(p);
            }
        }

        let candidates = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            "/usr/bin/chromium",
            "/usr/bin/google-chrome",
        ];

        candidates.iter().map(PathBuf::from).find(|p| p.is_file())
    }

    #[tokio::test]
    async fn real_chromium_websocket_connect_and_close() {
        let Some(exe) = find_test_browser() else {
            eprintln!("skipping real Chromium WebSocket test: no browser executable found");
            return;
        };

        let temp_dir =
            std::env::temp_dir().join(format!("auto-surf-ws-test-{}", std::process::id()));

        let config = LaunchConfig::new(exe)
            .remote_debugging_port(0)
            .headless(true)
            .user_data_dir(&temp_dir);

        let mut process = ChromiumProcess::launch(config)
            .await
            .expect("chromium should launch");

        let endpoint = discover_endpoint(&process, DiscoveryConfig::default())
            .await
            .expect("should discover CDP endpoint");

        let mut transport = WebSocketTransport::connect(&endpoint.ws_url)
            .await
            .expect("should connect to Chromium WebSocket");

        assert!(!transport.is_closed());
        transport.close().await.expect("should close WebSocket");
        assert!(transport.is_closed());

        process.shutdown().await.expect("shutdown should succeed");
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
