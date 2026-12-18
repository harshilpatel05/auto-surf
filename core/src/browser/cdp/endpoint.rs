//! CDP HTTP endpoint discovery (`/json/version` and `DevToolsActivePort`).

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;
use tracing::{debug, trace};

use crate::browser::cdp::error::CdpError;
use crate::browser::process::ChromiumProcess;

/// Configuration for polling Chromium's CDP debugging endpoint.
#[derive(Debug, Clone)]
pub struct DiscoveryConfig {
    /// Maximum total time to wait for endpoint discovery.
    pub timeout: Duration,
    /// Delay between polling attempts.
    pub poll_interval: Duration,
    /// Per-request HTTP timeout for `/json/version`.
    pub request_timeout: Duration,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            poll_interval: Duration::from_millis(50),
            request_timeout: Duration::from_secs(2),
        }
    }
}

/// Discovered CDP debugging endpoint metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdpEndpoint {
    /// Active TCP port Chromium is listening on.
    pub port: u16,
    /// Full WebSocket debugger URL (e.g., `ws://127.0.0.1:9222/devtools/browser/...`).
    pub ws_url: String,
    /// Browser version string reported by `/json/version`.
    pub browser: Option<String>,
    /// CDP protocol version reported by `/json/version`.
    pub protocol_version: Option<String>,
    /// User-Agent string reported by `/json/version`.
    pub user_agent: Option<String>,
}

/// JSON payload returned by Chromium's `/json/version` endpoint.
#[derive(Debug, Deserialize)]
struct VersionResponse {
    #[serde(rename = "Browser")]
    browser: Option<String>,
    #[serde(rename = "Protocol-Version")]
    protocol_version: Option<String>,
    #[serde(rename = "User-Agent")]
    user_agent: Option<String>,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: Option<String>,
}

/// Discovers the CDP WebSocket endpoint for a running [`ChromiumProcess`].
///
/// - If `remote_debugging_port` is `0`, reads `DevToolsActivePort` from `user_data_dir`
///   to determine the dynamically assigned port.
/// - Queries `http://127.0.0.1:<port>/json/version` with bounded polling until
///   the endpoint is ready or `config.timeout` elapses.
pub async fn discover_endpoint(
    process: &ChromiumProcess,
    config: DiscoveryConfig,
) -> Result<CdpEndpoint, CdpError> {
    let launch_cfg = process.config();
    discover_endpoint_from_params(
        launch_cfg.remote_debugging_port,
        launch_cfg.user_data_dir.as_deref(),
        config,
    )
    .await
}

/// Discovers the CDP endpoint given a configured port and optional `user_data_dir`.
pub async fn discover_endpoint_from_params(
    configured_port: u16,
    user_data_dir: Option<&Path>,
    config: DiscoveryConfig,
) -> Result<CdpEndpoint, CdpError> {
    if configured_port == 0 && user_data_dir.is_none() {
        return Err(CdpError::MissingUserDataDir);
    }

    let client = reqwest::Client::builder()
        .timeout(config.request_timeout)
        .build()
        .map_err(CdpError::HttpConnectionFailed)?;

    let deadline = Instant::now() + config.timeout;
    let mut last_error;

    loop {
        match try_discover_once(&client, configured_port, user_data_dir).await {
            Ok(endpoint) => {
                debug!(port = endpoint.port, ws_url = %endpoint.ws_url, "discovered CDP endpoint");
                return Ok(endpoint);
            }
            Err(err) => {
                // Non-retryable configuration/validation errors should fail fast.
                if is_fatal_discovery_error(&err) {
                    return Err(err);
                }

                last_error = Some(err.to_string());
                trace!(error = %err, "CDP endpoint not ready yet, retrying");

                if Instant::now() >= deadline {
                    return Err(CdpError::DiscoveryTimeout {
                        timeout: config.timeout,
                        last_error,
                    });
                }

                let remaining = deadline.saturating_duration_since(Instant::now());
                let sleep_for = config.poll_interval.min(remaining);
                if !sleep_for.is_zero() {
                    tokio::time::sleep(sleep_for).await;
                }
            }
        }
    }
}

/// Returns `true` for errors that will not resolve by retrying.
fn is_fatal_discovery_error(err: &CdpError) -> bool {
    matches!(
        err,
        CdpError::MissingUserDataDir
            | CdpError::InvalidJsonResponse(_)
            | CdpError::MissingWebSocketUrl
            | CdpError::InvalidWebSocketUrl(_)
    )
}

async fn try_discover_once(
    client: &reqwest::Client,
    configured_port: u16,
    user_data_dir: Option<&Path>,
) -> Result<CdpEndpoint, CdpError> {
    let port = if configured_port == 0 {
        let dir = user_data_dir.ok_or(CdpError::MissingUserDataDir)?;
        let active_port_path = dir.join("DevToolsActivePort");
        let contents = tokio::fs::read_to_string(&active_port_path)
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    CdpError::EndpointFileNotFound(active_port_path.clone())
                } else {
                    CdpError::Io(e)
                }
            })?;
        let (port, _ws_path) = parse_devtools_active_port(&contents, &active_port_path)?;
        port
    } else {
        configured_port
    };

    fetch_version(client, port).await
}

/// Parses Chromium's `DevToolsActivePort` file (`<port>\n<ws_path>`).
pub fn parse_devtools_active_port(contents: &str, path: &Path) -> Result<(u16, String), CdpError> {
    let mut lines = contents.lines();

    let port_line = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CdpError::InvalidEndpointFile {
            path: path.to_path_buf(),
            reason: "missing port on first line".to_string(),
        })?;

    let port: u16 = port_line
        .parse()
        .map_err(|_| CdpError::InvalidEndpointFile {
            path: path.to_path_buf(),
            reason: format!("invalid port number: {port_line}"),
        })?;

    if port == 0 {
        return Err(CdpError::InvalidEndpointFile {
            path: path.to_path_buf(),
            reason: "port must be greater than 0".to_string(),
        });
    }

    let ws_path = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CdpError::InvalidEndpointFile {
            path: path.to_path_buf(),
            reason: "missing WebSocket path on second line".to_string(),
        })?;

    if !ws_path.starts_with('/') {
        return Err(CdpError::InvalidEndpointFile {
            path: path.to_path_buf(),
            reason: format!("WebSocket path must start with '/': {ws_path}"),
        });
    }

    Ok((port, ws_path.to_string()))
}

/// Queries `http://127.0.0.1:<port>/json/version` and validates `webSocketDebuggerUrl`.
async fn fetch_version(client: &reqwest::Client, port: u16) -> Result<CdpEndpoint, CdpError> {
    let url = format!("http://127.0.0.1:{port}/json/version");
    let response = client.get(&url).send().await.map_err(|err| {
        if err.is_timeout() {
            CdpError::HttpTimeout(err)
        } else {
            CdpError::HttpConnectionFailed(err)
        }
    })?;

    let body = response.text().await.map_err(|err| {
        if err.is_timeout() {
            CdpError::HttpTimeout(err)
        } else {
            CdpError::HttpConnectionFailed(err)
        }
    })?;

    let parsed: VersionResponse =
        serde_json::from_str(&body).map_err(CdpError::InvalidJsonResponse)?;

    let ws_url = parsed
        .web_socket_debugger_url
        .filter(|s| !s.trim().is_empty())
        .ok_or(CdpError::MissingWebSocketUrl)?;

    validate_ws_url(&ws_url)?;

    Ok(CdpEndpoint {
        port,
        ws_url,
        browser: parsed.browser,
        protocol_version: parsed.protocol_version,
        user_agent: parsed.user_agent,
    })
}

/// Validates that the discovered URL is a well-formed `ws://` or `wss://` URL.
pub fn validate_ws_url(url: &str) -> Result<(), CdpError> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
        .ok_or_else(|| CdpError::InvalidWebSocketUrl(url.to_string()))?;

    let (host, path) = rest
        .split_once('/')
        .ok_or_else(|| CdpError::InvalidWebSocketUrl(url.to_string()))?;

    if host.is_empty() || path.is_empty() {
        return Err(CdpError::InvalidWebSocketUrl(url.to_string()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::browser::process::LaunchConfig;

    /// Spawns a minimal one-shot HTTP/1.1 mock server returning the given status and body.
    async fn spawn_mock_http_server(status_line: &str, body: &str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let port = listener.local_addr().expect("local_addr").port();
        let response = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );

        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        port
    }

    #[tokio::test]
    async fn fixed_port_endpoint_discovery() {
        let body = r#"{
            "Browser": "Chrome/131.0.0.0",
            "Protocol-Version": "1.3",
            "User-Agent": "Mozilla/5.0",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/browser/abc-123"
        }"#;
        let port = spawn_mock_http_server("200 OK", body).await;

        let endpoint = discover_endpoint_from_params(port, None, DiscoveryConfig::default())
            .await
            .expect("should discover fixed port endpoint");

        assert_eq!(endpoint.port, port);
        assert_eq!(
            endpoint.ws_url,
            "ws://127.0.0.1:9222/devtools/browser/abc-123"
        );
        assert_eq!(endpoint.browser.as_deref(), Some("Chrome/131.0.0.0"));
        assert_eq!(endpoint.protocol_version.as_deref(), Some("1.3"));
        assert_eq!(endpoint.user_agent.as_deref(), Some("Mozilla/5.0"));
    }

    #[tokio::test]
    async fn dynamic_port_endpoint_discovery() {
        let body = r#"{
            "Browser": "Chrome/131.0.0.0",
            "Protocol-Version": "1.3",
            "webSocketDebuggerUrl": "ws://127.0.0.1:45678/devtools/browser/dyn-1"
        }"#;
        let port = spawn_mock_http_server("200 OK", body).await;

        let temp_dir =
            std::env::temp_dir().join(format!("auto-surf-dyn-test-{}", std::process::id()));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        std::fs::write(
            temp_dir.join("DevToolsActivePort"),
            format!("{port}\n/devtools/browser/dyn-1\n"),
        )
        .expect("write DevToolsActivePort");

        let endpoint =
            discover_endpoint_from_params(0, Some(&temp_dir), DiscoveryConfig::default())
                .await
                .expect("should discover dynamic port endpoint");

        assert_eq!(endpoint.port, port);
        assert_eq!(
            endpoint.ws_url,
            "ws://127.0.0.1:45678/devtools/browser/dyn-1"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn missing_devtools_active_port_times_out() {
        let temp_dir =
            std::env::temp_dir().join(format!("auto-surf-missing-port-{}", std::process::id()));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");

        let cfg = DiscoveryConfig {
            timeout: Duration::from_millis(120),
            poll_interval: Duration::from_millis(30),
            request_timeout: Duration::from_millis(100),
        };

        let err = discover_endpoint_from_params(0, Some(&temp_dir), cfg)
            .await
            .unwrap_err();

        assert!(matches!(err, CdpError::DiscoveryTimeout { .. }));
        if let CdpError::DiscoveryTimeout { last_error, .. } = err {
            assert!(last_error
                .as_deref()
                .unwrap_or_default()
                .contains("DevToolsActivePort"));
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn invalid_port_in_endpoint_file() {
        let path = Path::new("DevToolsActivePort");

        let err = parse_devtools_active_port("notaport\n/devtools/browser/1", path).unwrap_err();
        assert!(matches!(err, CdpError::InvalidEndpointFile { .. }));

        let err = parse_devtools_active_port("0\n/devtools/browser/1", path).unwrap_err();
        assert!(matches!(err, CdpError::InvalidEndpointFile { .. }));

        let err = parse_devtools_active_port("9222\n", path).unwrap_err();
        assert!(matches!(err, CdpError::InvalidEndpointFile { .. }));
    }

    #[tokio::test]
    async fn malformed_json_returns_error() {
        let port = spawn_mock_http_server("200 OK", "{not valid json").await;
        let err = discover_endpoint_from_params(port, None, DiscoveryConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err, CdpError::InvalidJsonResponse(_)));
    }

    #[tokio::test]
    async fn missing_websocket_url_returns_error() {
        let port = spawn_mock_http_server("200 OK", r#"{"Browser": "Chrome/131.0.0.0"}"#).await;
        let err = discover_endpoint_from_params(port, None, DiscoveryConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err, CdpError::MissingWebSocketUrl));
    }

    #[tokio::test]
    async fn http_connection_failure_times_out_with_connection_error() {
        // Bind and immediately drop a listener to get an unbound port.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let unbound_port = listener.local_addr().expect("addr").port();
        drop(listener);

        let cfg = DiscoveryConfig {
            timeout: Duration::from_millis(120),
            poll_interval: Duration::from_millis(30),
            request_timeout: Duration::from_millis(100),
        };

        let err = discover_endpoint_from_params(unbound_port, None, cfg)
            .await
            .unwrap_err();
        assert!(matches!(err, CdpError::DiscoveryTimeout { .. }));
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
    async fn real_chromium_endpoint_discovery() {
        let Some(exe) = find_test_browser() else {
            eprintln!("skipping real Chromium discovery test: no browser executable found");
            return;
        };

        let temp_dir =
            std::env::temp_dir().join(format!("auto-surf-cdp-disc-{}", std::process::id()));

        let config = LaunchConfig::new(exe)
            .remote_debugging_port(0)
            .headless(true)
            .user_data_dir(&temp_dir);

        let mut process = ChromiumProcess::launch(config)
            .await
            .expect("chromium should launch");

        let endpoint = discover_endpoint(&process, DiscoveryConfig::default())
            .await
            .expect("should discover real Chromium CDP endpoint");

        assert!(endpoint.port > 0);
        assert!(endpoint.ws_url.starts_with("ws://"));
        assert!(endpoint.browser.is_some());

        process.shutdown().await.expect("shutdown should succeed");
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
