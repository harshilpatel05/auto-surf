# `core/src/browser`

Browser management and Chrome DevTools Protocol (CDP) modules.

## Files & Submodules

- **`mod.rs`**: Declares and exposes the `process` and `cdp` submodules.
- **`process/`**: Chromium child process launching, configuration, and lifecycle management.
- **`cdp/`**: Chrome DevTools Protocol endpoint discovery, WebSocket transport, message structures, command sending, and response dispatching.
