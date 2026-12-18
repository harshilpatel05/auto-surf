//! Chrome DevTools Protocol (CDP) message structures and parser.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browser::cdp::error::CdpError;

/// A CDP command sent from the client to Chromium.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CdpCommand {
    /// Unique numeric request identifier.
    pub id: u64,
    /// CDP method name (e.g., `"Browser.getVersion"`).
    pub method: String,
    /// Optional JSON parameters for the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    /// Optional target session identifier.
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

impl CdpCommand {
    /// Creates a new CDP command without parameters or session ID.
    pub fn new(id: u64, method: impl Into<String>) -> Self {
        Self {
            id,
            method: method.into(),
            params: None,
            session_id: None,
        }
    }

    /// Attaches JSON parameters to the command.
    pub fn with_params(mut self, params: Value) -> Self {
        self.params = Some(params);
        self
    }

    /// Attaches a session ID to the command.
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Serializes the command to a JSON string.
    pub fn to_json(&self) -> Result<String, CdpError> {
        serde_json::to_string(self).map_err(CdpError::ProtocolParseError)
    }
}

/// Structured error payload returned inside a failed [`CdpResponse`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CdpErrorPayload {
    /// Numeric CDP error code.
    pub code: i64,
    /// Human-readable error message.
    pub message: String,
    /// Optional additional error data.
    #[serde(default)]
    pub data: Option<Value>,
}

/// A CDP response returned by Chromium for a previously sent [`CdpCommand`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CdpResponse {
    /// Request identifier matching the originating [`CdpCommand::id`].
    pub id: u64,
    /// Result payload on success.
    #[serde(default)]
    pub result: Option<Value>,
    /// Error payload on failure.
    #[serde(default)]
    pub error: Option<CdpErrorPayload>,
    /// Optional target session identifier.
    #[serde(rename = "sessionId", default)]
    pub session_id: Option<String>,
}

impl CdpResponse {
    /// Returns `true` if this response represents a CDP error.
    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }
}

/// An unsolicited CDP event emitted by Chromium.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CdpEvent {
    /// CDP event name (e.g., `"Page.loadEventFired"`).
    pub method: String,
    /// Optional event parameters.
    #[serde(default)]
    pub params: Option<Value>,
    /// Optional target session identifier.
    #[serde(rename = "sessionId", default)]
    pub session_id: Option<String>,
}

/// Classified incoming CDP message.
#[derive(Debug, Clone, PartialEq)]
pub enum CdpMessage {
    /// A response to a command (contains `id`).
    Response(CdpResponse),
    /// An unsolicited event (contains `method` without `id`).
    Event(CdpEvent),
}

/// Parses a raw JSON text frame into a classified [`CdpMessage`].
///
/// - Messages with `id` (and no `method`) are parsed as [`CdpMessage::Response`].
/// - Messages with `method` (and no `id`) are parsed as [`CdpMessage::Event`].
/// - Ambiguous messages (both `id` and `method`) or messages missing both
///   return [`CdpError::InvalidProtocolMessage`].
pub fn parse_message(raw: &str) -> Result<CdpMessage, CdpError> {
    let value: Value = serde_json::from_str(raw).map_err(CdpError::ProtocolParseError)?;

    let obj = value.as_object().ok_or_else(|| {
        CdpError::InvalidProtocolMessage("expected top-level JSON object".to_string())
    })?;

    let has_id = obj.contains_key("id");
    let has_method = obj.contains_key("method");

    match (has_id, has_method) {
        (true, false) => {
            let response: CdpResponse =
                serde_json::from_value(value).map_err(CdpError::ProtocolParseError)?;
            Ok(CdpMessage::Response(response))
        }
        (false, true) => {
            let event: CdpEvent =
                serde_json::from_value(value).map_err(CdpError::ProtocolParseError)?;
            Ok(CdpMessage::Event(event))
        }
        (true, true) => Err(CdpError::InvalidProtocolMessage(
            "ambiguous message contains both 'id' and 'method'".to_string(),
        )),
        (false, false) => Err(CdpError::InvalidProtocolMessage(
            "message must contain either 'id' or 'method'".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serialize_command_with_params() {
        let cmd = CdpCommand::new(1, "Page.navigate").with_params(json!({
            "url": "https://example.com"
        }));
        let json_str = cmd.to_json().expect("serialize");
        let parsed: Value = serde_json::from_str(&json_str).expect("valid json");

        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["method"], "Page.navigate");
        assert_eq!(parsed["params"]["url"], "https://example.com");
        assert!(parsed.get("sessionId").is_none());
    }

    #[test]
    fn serialize_command_without_params() {
        let cmd = CdpCommand::new(2, "Browser.getVersion");
        let json_str = cmd.to_json().expect("serialize");
        let parsed: Value = serde_json::from_str(&json_str).expect("valid json");

        assert_eq!(parsed["id"], 2);
        assert_eq!(parsed["method"], "Browser.getVersion");
        assert!(parsed.get("params").is_none());
        assert!(parsed.get("sessionId").is_none());
    }

    #[test]
    fn serialize_command_with_session_id() {
        let cmd = CdpCommand::new(3, "Runtime.evaluate")
            .with_params(json!({ "expression": "1 + 1" }))
            .with_session_id("session-42");

        let json_str = cmd.to_json().expect("serialize");
        let parsed: Value = serde_json::from_str(&json_str).expect("valid json");

        assert_eq!(parsed["id"], 3);
        assert_eq!(parsed["method"], "Runtime.evaluate");
        assert_eq!(parsed["sessionId"], "session-42");
    }

    #[test]
    fn deserialize_successful_response() {
        let raw = r#"{"id":1,"result":{"product":"Chrome/131.0.0.0"}}"#;
        let msg = parse_message(raw).expect("parse response");

        match msg {
            CdpMessage::Response(resp) => {
                assert_eq!(resp.id, 1);
                assert!(!resp.is_error());
                assert_eq!(resp.error, None);
                assert_eq!(resp.result.expect("result")["product"], "Chrome/131.0.0.0");
            }
            CdpMessage::Event(_) => panic!("expected response"),
        }
    }

    #[test]
    fn deserialize_error_response() {
        let raw = r#"{
            "id": 7,
            "error": {
                "code": -32601,
                "message": "'Foo.bar' wasn't found",
                "data": {"detail": "unknown method"}
            }
        }"#;
        let msg = parse_message(raw).expect("parse error response");

        match msg {
            CdpMessage::Response(resp) => {
                assert_eq!(resp.id, 7);
                assert!(resp.is_error());
                let err = resp.error.expect("error payload");
                assert_eq!(err.code, -32601);
                assert_eq!(err.message, "'Foo.bar' wasn't found");
                assert_eq!(err.data.expect("data")["detail"], "unknown method");
            }
            CdpMessage::Event(_) => panic!("expected response"),
        }
    }

    #[test]
    fn deserialize_event() {
        let raw = r#"{"method":"Page.loadEventFired","params":{"timestamp":123.45}}"#;
        let msg = parse_message(raw).expect("parse event");

        match msg {
            CdpMessage::Event(evt) => {
                assert_eq!(evt.method, "Page.loadEventFired");
                assert_eq!(evt.params.expect("params")["timestamp"], 123.45);
                assert_eq!(evt.session_id, None);
            }
            CdpMessage::Response(_) => panic!("expected event"),
        }
    }

    #[test]
    fn deserialize_event_with_session_id() {
        let raw = r#"{
            "method": "Runtime.consoleAPICalled",
            "params": {"type": "log"},
            "sessionId": "sess-99"
        }"#;
        let msg = parse_message(raw).expect("parse event");

        match msg {
            CdpMessage::Event(evt) => {
                assert_eq!(evt.method, "Runtime.consoleAPICalled");
                assert_eq!(evt.session_id.as_deref(), Some("sess-99"));
            }
            CdpMessage::Response(_) => panic!("expected event"),
        }
    }

    #[test]
    fn reject_missing_required_fields() {
        let raw = r#"{"params":{"a":1}}"#;
        let err = parse_message(raw).unwrap_err();
        assert!(matches!(err, CdpError::InvalidProtocolMessage(_)));
    }

    #[test]
    fn reject_malformed_json() {
        let err = parse_message("{not valid json").unwrap_err();
        assert!(matches!(err, CdpError::ProtocolParseError(_)));
    }

    #[test]
    fn reject_ambiguous_and_non_object_messages() {
        let ambiguous = r#"{"id":1,"method":"Page.reload"}"#;
        let err = parse_message(ambiguous).unwrap_err();
        assert!(matches!(err, CdpError::InvalidProtocolMessage(_)));

        let array_msg = r#"[1, 2, 3]"#;
        let err = parse_message(array_msg).unwrap_err();
        assert!(matches!(err, CdpError::InvalidProtocolMessage(_)));
    }
}
