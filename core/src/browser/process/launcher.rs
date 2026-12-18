//! Chromium process launcher and lifecycle management.

use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use thiserror::Error;
use tokio::process::{Child, Command};
use tracing::{debug, info, warn};

/// Errors that can occur when launching or managing a Chromium process.
#[derive(Debug, Error)]
pub enum ProcessError {
    /// The configured Chromium executable path does not exist or is not a file.
    #[error("chromium executable not found at: {0}")]
    ExecutableNotFound(PathBuf),

    /// Failed to spawn the Chromium child process.
    #[error("failed to spawn chromium process: {0}")]
    SpawnFailed(#[source] std::io::Error),

    /// Chromium exited immediately after launch.
    #[error("chromium exited immediately with status: {0}")]
    ImmediateExit(ExitStatus),

    /// Failed to query or wait on the Chromium child process.
    #[error("process wait/status error: {0}")]
    WaitFailed(#[source] std::io::Error),

    /// Failed to terminate the Chromium child process.
    #[error("failed to terminate chromium process: {0}")]
    KillFailed(#[source] std::io::Error),
}

/// Configuration for launching a Chromium browser process.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Path to the Chromium/Chrome executable.
    pub executable_path: PathBuf,

    /// Remote debugging port (`0` lets Chromium choose an ephemeral port).
    pub remote_debugging_port: u16,

    /// Optional user data directory for the browser profile.
    pub user_data_dir: Option<PathBuf>,

    /// Whether to run Chromium in headless mode.
    pub headless: bool,

    /// Additional command-line arguments passed to Chromium.
    pub args: Vec<String>,
}

impl LaunchConfig {
    /// Creates a new `LaunchConfig` with sensible defaults for the given executable.
    pub fn new(executable_path: impl Into<PathBuf>) -> Self {
        Self {
            executable_path: executable_path.into(),
            remote_debugging_port: 0,
            user_data_dir: None,
            headless: true,
            args: Vec::new(),
        }
    }

    /// Sets the remote debugging port (`0` for ephemeral).
    pub fn remote_debugging_port(mut self, port: u16) -> Self {
        self.remote_debugging_port = port;
        self
    }

    /// Sets the user data directory.
    pub fn user_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.user_data_dir = Some(dir.into());
        self
    }

    /// Enables or disables headless mode.
    pub fn headless(mut self, headless: bool) -> Self {
        self.headless = headless;
        self
    }

    /// Appends extra command-line arguments.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Builds the argument list that will be passed to the Chromium executable.
    pub fn build_args(&self) -> Vec<String> {
        let mut cmd_args = Vec::new();

        cmd_args.push(format!(
            "--remote-debugging-port={}",
            self.remote_debugging_port
        ));

        if self.headless {
            cmd_args.push("--headless=new".to_string());
        }

        if let Some(ref dir) = self.user_data_dir {
            cmd_args.push(format!("--user-data-dir={}", dir.display()));
        }

        // Suppress first-run UI and default-browser prompts so headless/automated
        // sessions start cleanly without blocking on modal dialogs.
        cmd_args.push("--no-first-run".to_string());
        cmd_args.push("--no-default-browser-check".to_string());
        cmd_args.extend(self.args.iter().cloned());

        cmd_args
    }
}

/// Handle to a running Chromium child process.
#[derive(Debug)]
pub struct ChromiumProcess {
    child: Child,
    pid: Option<u32>,
    config: LaunchConfig,
}

impl ChromiumProcess {
    /// Launches a Chromium process using the provided [`LaunchConfig`].
    pub async fn launch(config: LaunchConfig) -> Result<Self, ProcessError> {
        if !config.executable_path.is_file() {
            return Err(ProcessError::ExecutableNotFound(
                config.executable_path.clone(),
            ));
        }

        let args = config.build_args();
        debug!(
            executable = %config.executable_path.display(),
            ?args,
            "launching chromium process"
        );

        let mut command = Command::new(&config.executable_path);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            // Safety net: ensure the child process is terminated if `ChromiumProcess`
            // is dropped without calling `shutdown()`.
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(ProcessError::SpawnFailed)?;
        let pid = child.id();

        // Yield briefly so immediate startup failures (e.g., invalid flags or
        // profile lock conflicts) surface before returning `Ok`.
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Some(status) = child.try_wait().map_err(ProcessError::WaitFailed)? {
            warn!(?pid, %status, "chromium exited immediately after launch");
            return Err(ProcessError::ImmediateExit(status));
        }

        info!(?pid, "chromium process launched");
        Ok(Self { child, pid, config })
    }

    /// Returns the OS process ID if available.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Returns a reference to the launch configuration.
    pub fn config(&self) -> &LaunchConfig {
        &self.config
    }

    /// Checks whether the Chromium process is still running.
    pub fn is_running(&mut self) -> Result<bool, ProcessError> {
        let exited = self.child.try_wait().map_err(ProcessError::WaitFailed)?;
        Ok(exited.is_none())
    }

    /// Gracefully shuts down the Chromium process and waits for it to exit.
    pub async fn shutdown(&mut self) -> Result<ExitStatus, ProcessError> {
        if let Some(status) = self.child.try_wait().map_err(ProcessError::WaitFailed)? {
            debug!(pid = ?self.pid, %status, "chromium process already exited");
            return Ok(status);
        }

        info!(pid = ?self.pid, "shutting down chromium process");
        self.child.kill().await.map_err(ProcessError::KillFailed)?;
        let status = self.child.wait().await.map_err(ProcessError::WaitFailed)?;
        info!(pid = ?self.pid, %status, "chromium process terminated");
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_args_includes_defaults_and_custom_args() {
        let config = LaunchConfig::new("/usr/bin/chromium")
            .remote_debugging_port(9222)
            .headless(true)
            .user_data_dir("/tmp/profile")
            .args(["--disable-gpu", "--mute-audio"]);

        let args = config.build_args();
        assert!(args.contains(&"--remote-debugging-port=9222".to_string()));
        assert!(args.contains(&"--headless=new".to_string()));
        assert!(args.iter().any(|a| a.starts_with("--user-data-dir=")));
        assert!(args.contains(&"--no-first-run".to_string()));
        assert!(args.contains(&"--no-default-browser-check".to_string()));
        assert!(args.contains(&"--disable-gpu".to_string()));
        assert!(args.contains(&"--mute-audio".to_string()));
    }

    #[test]
    fn build_args_omits_headless_when_disabled() {
        let config = LaunchConfig::new("/usr/bin/chromium").headless(false);
        let args = config.build_args();
        assert!(!args.iter().any(|a| a.starts_with("--headless")));
    }

    #[tokio::test]
    async fn launch_fails_when_executable_missing() {
        let config = LaunchConfig::new("nonexistent/path/to/chromium");
        let err = ChromiumProcess::launch(config).await.unwrap_err();
        assert!(matches!(err, ProcessError::ExecutableNotFound(_)));
    }

    /// Helper to locate a Chromium-based browser on the host for integration tests.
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
    async fn launch_and_shutdown_real_chromium() {
        let Some(exe) = find_test_browser() else {
            eprintln!("skipping real Chromium test: no browser executable found");
            return;
        };

        let temp_dir = std::env::temp_dir().join(format!("auto-surf-test-{}", std::process::id()));

        let config = LaunchConfig::new(exe)
            .remote_debugging_port(0)
            .headless(true)
            .user_data_dir(&temp_dir);

        let mut process = ChromiumProcess::launch(config)
            .await
            .expect("chromium should launch");

        assert!(process.pid().is_some(), "PID should be tracked");
        assert!(
            process.is_running().expect("is_running should succeed"),
            "chromium should be running"
        );

        let _status = process
            .shutdown()
            .await
            .expect("chromium should shut down cleanly");

        assert!(
            !process.is_running().expect("is_running should succeed"),
            "chromium should no longer be running after shutdown"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
