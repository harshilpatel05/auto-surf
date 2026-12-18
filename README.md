<p align="center">
  <img src="assets/logo.png" alt="Auto Surf Logo" width="180" />
</p>

# Auto Surf

A browser automation engine built from scratch in Rust, inspired by Playwright.

Auto Surf communicates directly with Chromium through the Chrome DevTools Protocol (CDP) without relying on Playwright, Puppeteer, Selenium, or any existing browser automation framework.

## Technology Stack

- **Language:** Rust (2021 edition)
- **Async Runtime:** Tokio
- **WebSocket:** tokio-tungstenite
- **Serialization:** Serde & serde_json
- **HTTP Client:** reqwest
- **Error Handling:** thiserror
- **Logging:** tracing

## Project Structure

```text
auto-surf/
├── Cargo.toml          # Workspace configuration
├── Cargo.lock          # Dependency lockfile
├── README.md
├── core/               # Core CDP & browser engine crate (`auto-surf-core`)
│   ├── Cargo.toml
│   └── src/
│       ├── lib.rs
│       └── browser/
│           ├── mod.rs
│           └── cdp/
│               ├── mod.rs
│               ├── connection.rs
│               └── error.rs
└── examples/           # Usage examples
```

## Roadmap

1. **Phase 1 — Browser Engine Foundation:** Chromium process launcher, CDP endpoint discovery, WebSocket connection, message protocol, command/response/event dispatchers, concurrency, timeouts, failure handling, and graceful shutdown.
2. **Phase 2 — CDP Domain Implementation:** Incremental implementation of CDP domains (`Browser`, `Target`, `Page`, `Runtime`, `DOM`, `Input`, etc.).
3. **Phase 3 — Browser Abstraction:** High-level Rust APIs (`Browser`, `BrowserContext`, `Page`, `Frame`, `Locator`, `ElementHandle`, `Keyboard`, `Mouse`).
4. **Phase 4 — Automation Engine:** Navigation, element selection, input actions, waiting, screenshots, JS evaluation, and network interception.
