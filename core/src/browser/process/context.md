# `core/src/browser/process`

Chromium process launching and lifecycle management.

## Files

- **`mod.rs`**: Exposes `launcher` and re-exports `ChromiumProcess`, `LaunchConfig`, and `ProcessError`.
- **`launcher.rs`**:
  - `LaunchConfig`: Builder-style configuration for Chromium executable path, remote debugging port (`0` for ephemeral), `user_data_dir`, `headless` mode, and extra CLI flags.
  - `ChromiumProcess`: Spawns Chromium asynchronously via `tokio::process::Command` with `kill_on_drop(true)`, tracks `pid`, detects immediate startup failures, and provides `is_running()` and `shutdown()`.
  - `ProcessError`: Typed error enum for executable lookup, spawn, wait, and termination failures.
