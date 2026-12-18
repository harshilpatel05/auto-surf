//! CDP command serialization and transmission over WebSocket transport.

use tracing::debug;

use crate::browser::cdp::error::CdpError;
use crate::browser::cdp::protocol::CdpCommand;
use crate::browser::cdp::transport::WebSocketTransport;

/// Sends serialized [`CdpCommand`] messages over a [`WebSocketTransport`].
///
/// This layer handles only serialization and transmission; request ID
/// allocation and response correlation belong to later layers.
#[derive(Debug, Default, Clone, Copy)]
pub struct CdpCommandSender;

impl CdpCommandSender {
    /// Serializes `command` to CDP JSON and sends it over `transport`.
    ///
    /// Retains the caller-provided `command.id` without modification.
    pub async fn send(
        transport: &mut WebSocketTransport,
        command: &CdpCommand,
    ) -> Result<(), CdpError> {
        let json = command.to_json()?;
        debug!(
            id = command.id,
            method = %command.method,
            session_id = ?command.session_id,
            "sending CDP command"
        );
        transport.send_text(json).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    async fn spawn_mock_ws_server() -> (u16, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock ws server");
        let port = listener.local_addr().expect("local_addr").port();
        (port, listener)
    }

    #[tokio::test]
    async fn send_command_with_params_verifies_exact_json() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");
            let msg = ws.next().await.expect("frame").expect("ok");
            let text = msg.into_text().expect("text");
            let parsed: Value = serde_json::from_str(&text).expect("valid json");
            assert_eq!(parsed["id"], 10);
            assert_eq!(parsed["method"], "Page.navigate");
            assert_eq!(parsed["params"]["url"], "https://example.com");
            assert!(parsed.get("sessionId").is_none());
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        let cmd = CdpCommand::new(10, "Page.navigate")
            .with_params(json!({ "url": "https://example.com" }));

        CdpCommandSender::send(&mut transport, &cmd)
            .await
            .expect("send command");

        transport.close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn send_command_without_params() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");
            let msg = ws.next().await.expect("frame").expect("ok");
            let text = msg.into_text().expect("text");
            assert_eq!(text, r#"{"id":42,"method":"Browser.getVersion"}"#);
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        let cmd = CdpCommand::new(42, "Browser.getVersion");
        CdpCommandSender::send(&mut transport, &cmd)
            .await
            .expect("send command");

        transport.close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn send_command_with_session_id_and_preserved_ids() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(stream).await.expect("ws handshake");

            let first: Value = serde_json::from_str(
                &ws.next()
                    .await
                    .expect("frame 1")
                    .expect("ok")
                    .into_text()
                    .expect("text"),
            )
            .expect("json");
            assert_eq!(first["id"], 99);
            assert_eq!(first["sessionId"], "sess-1");

            let second: Value = serde_json::from_str(
                &ws.next()
                    .await
                    .expect("frame 2")
                    .expect("ok")
                    .into_text()
                    .expect("text"),
            )
            .expect("json");
            assert_eq!(second["id"], 7);
            assert_eq!(second["method"], "Runtime.evaluate");
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");

        let cmd1 = CdpCommand::new(99, "Target.getTargets").with_session_id("sess-1");
        let cmd2 = CdpCommand::new(7, "Runtime.evaluate").with_params(json!({ "expression": "1" }));

        CdpCommandSender::send(&mut transport, &cmd1)
            .await
            .expect("send cmd1");
        CdpCommandSender::send(&mut transport, &cmd2)
            .await
            .expect("send cmd2");

        transport.close().await.expect("close");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn send_returns_error_when_transport_closed() {
        let (port, listener) = spawn_mock_ws_server().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ws = accept_async(stream).await.expect("ws handshake");
        });

        let mut transport = WebSocketTransport::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect");
        transport.close().await.expect("close");

        let cmd = CdpCommand::new(1, "Browser.getVersion");
        let err = CdpCommandSender::send(&mut transport, &cmd)
            .await
            .unwrap_err();
        assert!(matches!(err, CdpError::WebSocketClosed));

        server.await.expect("server task");
    }
}
