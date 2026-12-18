# `core/src/browser/cdp`

Chrome DevTools Protocol (CDP) client infrastructure.

## Files

- **`mod.rs`**: Declares CDP submodules and re-exports core public types.
- **`error.rs`**: `CdpError` enum covering endpoint discovery, WebSocket transport, protocol parsing, pending request registry, and CDP protocol error payloads.
- **`endpoint.rs`**:
  - `DiscoveryConfig`, `CdpEndpoint`, `discover_endpoint`, `discover_endpoint_from_params`.
  - Discovers Chromium's WebSocket debugger URL via `DevToolsActivePort` (when `port == 0`) and `http://127.0.0.1:<port>/json/version` with bounded polling.
- **`transport.rs`**:
  - `WebSocketTransport`: Async WebSocket client (`tokio-tungstenite`) for connecting, sending/receiving UTF-8 text frames, handling Ping/Pong/Close, and graceful shutdown.
- **`protocol.rs`**:
  - `CdpCommand`, `CdpResponse`, `CdpErrorPayload`, `CdpEvent`, `CdpMessage`, and `parse_message`.
  - Serde-based serialization/deserialization and classification of responses (`id`) vs. events (`method`).
- **`command.rs`**:
  - `CdpCommandSender`: Serializes `CdpCommand` and transmits it over `WebSocketTransport` while preserving caller-provided request IDs.
- **`pending.rs`**:
  - `PendingRequests` and `PendingRequestGuard`: Thread-safe `u64`-keyed registry of in-flight requests backed by `oneshot` channels, with `Drop`-based cancellation cleanup.
- **`dispatcher.rs`**:
  - `CdpResponseDispatcher`: Background Tokio task that continuously reads from `WebSocketTransport`, parses messages, routes `CdpMessage::Response` to matching pending requests, and (via `start_with_events`) routes `CdpMessage::Event` to `CdpEventDispatcher`.
- **`event.rs`**:
  - `CdpEventDispatcher`, `EventSubscription`, `DEFAULT_EVENT_CHANNEL_CAPACITY`: Thread-safe CDP event router with bounded per-subscriber `mpsc` channels (`subscribe_all`, `subscribe_method`) and drop-newest-on-full backpressure.
- **`connection.rs`**: Placeholder for unified CDP connection management (upcoming).
