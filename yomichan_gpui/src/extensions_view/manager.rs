use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;

use gpui_kit::Global;
use parking_lot::{Mutex, MutexGuard};

use crate::FastHashMap;
use crate::drafts::default_extensions_dir;
use crate::extension::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, load_external_manifests,
    save_external_manifest,
};

/// Resolves an extension command string into an executable path.
///
/// Expands leading `~/` and searches sibling executable directory + `$HOME/.cargo/bin`
/// when `cmd` is a bare binary name, falling back to `PATH`.
pub fn resolve_extension_command(cmd: &str) -> PathBuf {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }

    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }

    let as_path = Path::new(trimmed);
    if trimmed.contains('/') || trimmed.contains('\\') || as_path.is_absolute() {
        return as_path.to_path_buf();
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(trimmed);
            if sibling.is_file() {
                return sibling;
            }
        }
    }

    if let Some(home) = std::env::var_os("HOME") {
        let cargo_bin = PathBuf::from(home).join(".cargo").join("bin").join(trimmed);
        if cargo_bin.is_file() {
            return cargo_bin;
        }
    }

    PathBuf::from(trimmed)
}

#[cfg(target_os = "macos")]
fn bring_pid_to_front(pid: u32) {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

    std::thread::spawn(move || {
        for _ in 0..30 {
            if let Some(app) =
                NSRunningApplication::runningApplicationWithProcessIdentifier(pid as _)
            {
                #[allow(deprecated)]
                let _ = app.activateWithOptions(
                    NSApplicationActivationOptions::ActivateAllWindows
                        | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
                );
                if app.isActive() {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn bring_pid_to_front(_pid: u32) {}

/// Opens a file or folder using the operating system's default handler.
pub fn open_with_os(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()?;
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
    }
    Ok(())
}

/// Manages discovery and process lifecycle of out-of-process TCP IPC extensions.
#[derive(Default)]
pub struct ExternalExtensionsManager {
    pub manifests: Vec<(PathBuf, ExternalExtensionManifest)>,
    pub running_procs: FastHashMap<PathBuf, Child>,
}

impl Drop for ExternalExtensionsManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl ExternalExtensionsManager {
    pub fn reload(&mut self) {
        let dir = default_extensions_dir();
        let _ = fs::create_dir_all(&dir);
        self.manifests = load_external_manifests(&dir);
    }

    pub fn prune_exited(&mut self) {
        let keys: Vec<PathBuf> = self.running_procs.keys().cloned().collect();
        for key in keys {
            if let Some(child) = self.running_procs.get_mut(&key) {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.running_procs.remove(&key);
                }
            }
        }
    }

    pub fn is_running(&self, path: &Path) -> bool {
        self.running_procs.contains_key(path)
    }

    pub fn running_count(&self) -> usize {
        self.running_procs.len()
    }

    pub fn start(
        &mut self,
        path: &Path,
        manifest: &ExternalExtensionManifest,
        ipc_addr: &str,
    ) -> Result<String, String> {
        self.start_inner(path, manifest, ipc_addr, false)
    }

    fn start_inner(
        &mut self,
        path: &Path,
        manifest: &ExternalExtensionManifest,
        ipc_addr: &str,
        bring_to_front: bool,
    ) -> Result<String, String> {
        self.prune_exited();
        if let Some(child) = self.running_procs.get(path) {
            if bring_to_front {
                bring_pid_to_front(child.id());
            }
            return Ok(format!("Extension '{}' is already running.", manifest.name));
        }

        let bin = resolve_extension_command(&manifest.command);
        if bin.as_os_str().is_empty() {
            return Err(format!("Extension '{}' has an empty command.", manifest.name));
        }

        match Command::new(&bin)
            .args(&manifest.args)
            .env("YOMICHAN_IPC_ADDR", ipc_addr)
            .env("YOMICHAN_HOST_PID", std::process::id().to_string())
            .spawn()
        {
            Ok(child) => {
                if bring_to_front {
                    bring_pid_to_front(child.id());
                }
                self.running_procs.insert(path.to_path_buf(), child);
                Ok(format!("Started '{}'.", manifest.name))
            }
            Err(err) => Err(format!("Failed to launch '{}': {err}", bin.display())),
        }
    }

    pub fn stop(&mut self, path: &Path, name: &str) -> String {
        if let Some(mut child) = self.running_procs.remove(path) {
            terminate_child_gracefully(&mut child);
            format!("Stopped '{name}'.")
        } else {
            format!("'{name}' is not running.")
        }
    }

    pub fn toggle(
        &mut self,
        path: &Path,
        manifest: &ExternalExtensionManifest,
        ipc_addr: &str,
    ) -> Result<String, String> {
        self.prune_exited();
        if self.running_procs.contains_key(path) {
            Ok(self.stop(path, &manifest.name))
        } else {
            self.start_inner(path, manifest, ipc_addr, true)
        }
    }

    pub fn auto_start_all(&mut self, ipc_addr: &str) {
        self.reload();
        self.prune_exited();
        let to_start: Vec<(PathBuf, ExternalExtensionManifest)> = self
            .manifests
            .iter()
            .filter(|(_, m)| m.should_auto_start())
            .cloned()
            .collect();
        for (path, manifest) in to_start {
            if let Err(err) = self.start(&path, &manifest, ipc_addr) {
                tracing::warn!("{err}");
            }
        }
    }

    pub fn set_enabled(
        &mut self,
        path: &Path,
        enabled: bool,
        ipc_addr: &str,
    ) -> Result<String, String> {
        let Some(idx) = self.manifests.iter().position(|(p, _)| p == path) else {
            return Err("Extension manifest not found.".to_string());
        };
        self.manifests[idx].1.enabled = enabled;
        let updated = self.manifests[idx].1.clone();
        if let Err(err) = save_external_manifest(path, &updated) {
            return Err(format!("Failed to save manifest: {err}"));
        }

        if !enabled {
            if self.is_running(path) {
                return Ok(self.stop(path, &updated.name));
            }
            return Ok(format!("Disabled '{}'.", updated.name));
        }

        if updated.should_auto_start() {
            self.start(path, &updated, ipc_addr)
        } else {
            Ok(format!("Enabled '{}'.", updated.name))
        }
    }

    pub fn set_auto_start(&mut self, path: &Path, auto_start: bool) -> Result<(), String> {
        let Some(idx) = self.manifests.iter().position(|(p, _)| p == path) else {
            return Err("Extension manifest not found.".to_string());
        };
        self.manifests[idx].1.auto_start = auto_start;
        save_external_manifest(path, &self.manifests[idx].1)
            .map_err(|err| format!("Failed to save manifest: {err}"))
    }

    pub fn run_action(
        &self,
        manifest: &ExternalExtensionManifest,
        action: &ExtensionAction,
        ipc_addr: &str,
    ) -> Result<String, String> {
        if let Some(open_path) = action.open_path.as_deref().filter(|s| !s.is_empty()) {
            let resolved = resolve_extension_command(open_path);
            open_with_os(&resolved)
                .map_err(|err| format!("Failed to open '{}': {err}", resolved.display()))?;
            return Ok(format!("Opened '{}' for '{}'.", action.label, manifest.name));
        }

        let bin = resolve_extension_command(&manifest.command);
        let child = Command::new(&bin)
            .args(&action.args)
            .env("YOMICHAN_IPC_ADDR", ipc_addr)
            .spawn()
            .map_err(|err| format!("Failed to run '{}': {err}", action.label))?;
        bring_pid_to_front(child.id());
        Ok(format!("Ran '{}' for '{}'.", action.label, manifest.name))
    }

    pub fn uninstall(&mut self, path: &Path) -> Result<String, String> {
        let name = self
            .manifests
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, m)| m.name.clone())
            .unwrap_or_else(|| "extension".to_string());
        if self.is_running(path) {
            let _ = self.stop(path, &name);
        }
        fs::remove_file(path).map_err(|err| format!("Failed to remove manifest: {err}"))?;
        self.reload();
        Ok(format!("Removed '{name}'."))
    }

    pub fn stop_all(&mut self) {
        for (_, mut child) in self.running_procs.drain() {
            terminate_child_gracefully(&mut child);
        }
    }
}

fn terminate_child_gracefully(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid_str = child.id().to_string();
        if Command::new("kill")
            .args(["-TERM", &pid_str])
            .status()
            .is_ok_and(|s| s.success())
        {
            for _ in 0..60 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// App-lifetime shared handle to [`ExternalExtensionsManager`], registered as a GPUI [`Global`]
/// so running extensions survive closing and reopening the main window.
#[derive(Clone)]
pub struct SharedExtensionsManager(Arc<Mutex<ExternalExtensionsManager>>);

impl Global for SharedExtensionsManager {}

impl Default for SharedExtensionsManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedExtensionsManager {
    pub fn new() -> Self {
        let mut mgr = ExternalExtensionsManager::default();
        mgr.reload();
        Self(Arc::new(Mutex::new(mgr)))
    }

    pub fn lock(&self) -> MutexGuard<'_, ExternalExtensionsManager> {
        self.0.lock()
    }

    pub fn reload(&self) {
        self.0.lock().reload();
    }

    pub fn prune_exited(&self) {
        self.0.lock().prune_exited();
    }

    pub fn auto_start_all(&self, ipc_addr: &str) {
        self.0.lock().auto_start_all(ipc_addr);
    }

    pub fn running_count(&self) -> usize {
        let mut guard = self.0.lock();
        guard.prune_exited();
        guard.running_count()
    }

    pub fn stop_all(&self) {
        self.0.lock().stop_all();
    }
}

pub fn should_show_restart_button(manifest: &ExternalExtensionManifest, running: bool) -> bool {
    manifest.mode == ExtensionMode::Background && manifest.enabled && !running
}
