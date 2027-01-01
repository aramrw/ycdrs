use std::sync::atomic::{AtomicBool, Ordering};

static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_unix_signal(_sig: i32) {
    SIGNAL_SHUTDOWN.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn install_signal_handlers() {
    extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    unsafe {
        signal(SIGINT, handle_unix_signal);
        signal(SIGTERM, handle_unix_signal);
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

#[cfg(unix)]
fn current_ppid() -> u32 {
    extern "C" {
        fn getppid() -> u32;
    }
    unsafe { getppid() }
}

#[cfg(not(unix))]
fn current_ppid() -> u32 {
    0
}

#[cfg(unix)]
fn parent_or_host_exited(initial_ppid: u32, host_pid: Option<u32>) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if let Some(pid) = host_pid.filter(|&p| p > 1) {
        if unsafe { kill(pid as i32, 0) } != 0 {
            return true;
        }
    }
    initial_ppid > 1 && current_ppid() != initial_ppid
}

#[cfg(not(unix))]
fn parent_or_host_exited(_initial_ppid: u32, _host_pid: Option<u32>) -> bool {
    false
}

/// Safe lifecycle watchdog for background extensions spawned by `ycdrs`.
///
/// Installs `SIGINT`/`SIGTERM` handlers on Unix and detects when either the spawning parent
/// process or the explicit `host_pid` has exited, preventing zombie daemon processes.
#[derive(Clone, Copy, Debug)]
pub struct HostWatchdog {
    initial_ppid: u32,
    host_pid: Option<u32>,
    watch_parent: bool,
}

impl HostWatchdog {
    /// Installs OS termination signal handlers and snapshots the current parent PID.
    pub fn install(host_pid: Option<u32>) -> Self {
        install_signal_handlers();
        Self {
            initial_ppid: current_ppid(),
            host_pid,
            watch_parent: true,
        }
    }

    /// Disables parent/host exit monitoring (useful for standalone debug/test runs while
    /// keeping `SIGINT`/`SIGTERM` handling active).
    pub fn with_watch_parent(mut self, watch_parent: bool) -> Self {
        self.watch_parent = watch_parent;
        self
    }

    /// Returns `true` if a termination signal arrived or (when `watch_parent` is enabled)
    /// the parent/host process has exited.
    pub fn should_shutdown(&self) -> bool {
        SIGNAL_SHUTDOWN.load(Ordering::Relaxed)
            || (self.watch_parent && parent_or_host_exited(self.initial_ppid, self.host_pid))
    }
}
