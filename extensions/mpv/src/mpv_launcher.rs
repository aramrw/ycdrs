use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "webm", "mov", "avi", "m4v", "ts", "m2ts", "flv", "wmv", "ogv", "mpg", "mpeg",
];

/// Resolves the `mpv` executable path across `MPV_BIN`, `PATH`, and common macOS install locations.
pub fn resolve_mpv_binary() -> PathBuf {
    if let Some(custom) = std::env::var_os("MPV_BIN") {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return path;
        }
    }

    let bin_name = if cfg!(windows) { "mpv.exe" } else { "mpv" };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for candidate in [
            "/opt/homebrew/bin/mpv",
            "/usr/local/bin/mpv",
            "/Applications/mpv.app/Contents/MacOS/mpv",
        ] {
            let path = Path::new(candidate);
            if path.is_file() {
                return path.to_path_buf();
            }
        }
    }

    PathBuf::from(bin_name)
}

/// Case-insensitive natural ordering where contiguous ASCII digits are compared numerically
/// (e.g. `Ep 2.mkv` < `Ep 10.mkv`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);

    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let i_start = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let j_start = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }

            let a_digits = &ab[i_start..i];
            let b_digits = &bb[j_start..j];
            let a_trim = trim_leading_zeros(a_digits);
            let b_trim = trim_leading_zeros(b_digits);

            match a_trim.len().cmp(&b_trim.len()) {
                Ordering::Equal => match a_trim.cmp(b_trim) {
                    Ordering::Equal => match a_digits.len().cmp(&b_digits.len()) {
                        Ordering::Equal => continue,
                        ord => return ord,
                    },
                    ord => return ord,
                },
                ord => return ord,
            }
        }

        let ca = ab[i].to_ascii_lowercase();
        let cb = bb[j].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
        i += 1;
        j += 1;
    }

    ab.len().cmp(&bb.len())
}

fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_nonzero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len());
    &digits[first_nonzero..]
}

fn is_video_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    VIDEO_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Collects all video files inside `dir` (non-recursive), sorted in natural episode order.
pub fn collect_videos_in_folder(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut videos: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_video_file(path))
        .collect();
    videos.sort_by(|a, b| {
        let an = a.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        natural_cmp(an, bn)
    });
    videos
}

/// Expands a list of file/folder selections into concrete media targets.
pub fn expand_media_targets(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.is_dir() {
            out.extend(collect_videos_in_folder(path));
        } else {
            out.push(path.clone());
        }
    }
    out
}

/// Spawns `mpv` with JSON IPC enabled on `socket` and built-in subtitles hidden.
pub fn spawn_mpv(targets: &[PathBuf], socket: &Path) -> anyhow::Result<Child> {
    if targets.is_empty() {
        anyhow::bail!("No media targets selected");
    }

    #[cfg(unix)]
    if socket.exists() && std::os::unix::net::UnixStream::connect(socket).is_err() {
        let _ = fs::remove_file(socket);
    }

    let mpv_bin = resolve_mpv_binary();
    let ipc_arg = format!("--input-ipc-server={}", socket.to_string_lossy());
    let mut cmd = Command::new(&mpv_bin);
    cmd.arg(ipc_arg).arg("--sub-visibility=no");
    for target in targets {
        cmd.arg(target);
    }
    let child = cmd.spawn().map_err(|err| {
        anyhow::anyhow!("Could not launch mpv ({}): {err}", mpv_bin.display())
    })?;
    Ok(child)
}

/// Owns a child `mpv` process spawned by `yomichan-mpv` and cleans it up on relaunch or drop.
pub struct ManagedMpv {
    child: Option<Child>,
    socket: PathBuf,
}

impl Drop for ManagedMpv {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ManagedMpv {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            child: None,
            socket,
        }
    }

    pub fn launch(&mut self, targets: &[PathBuf]) -> anyhow::Result<()> {
        self.stop();
        let child = spawn_mpv(targets, &self.socket)?;
        self.child = Some(child);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{collect_videos_in_folder, natural_cmp};

    #[test]
    fn natural_cmp_orders_episodes_numerically() {
        assert_eq!(natural_cmp("Ep 2.mkv", "Ep 10.mkv"), Ordering::Less);
        assert_eq!(natural_cmp("S01E02.mp4", "S01E10.mp4"), Ordering::Less);
        assert_eq!(natural_cmp("ep01.mkv", "EP01.mkv"), Ordering::Equal);

        let mut names = vec!["Ep 10.mkv", "Ep 2.mkv", "Ep 1.mkv", "Ep 20.mkv"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["Ep 1.mkv", "Ep 2.mkv", "Ep 10.mkv", "Ep 20.mkv"]);
    }

    #[test]
    fn collects_only_videos_sorted_naturally() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yomichan_mpv_folder_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        fs::write(dir.join("Ep 10.mkv"), b"").unwrap();
        fs::write(dir.join("Ep 2.MKV"), b"").unwrap();
        fs::write(dir.join("Ep 1.mp4"), b"").unwrap();
        fs::write(dir.join("Ep 1.ass"), b"").unwrap();
        fs::write(dir.join("notes.txt"), b"").unwrap();
        fs::create_dir_all(dir.join("Extras")).unwrap();

        let collected = collect_videos_in_folder(&dir);
        let names: Vec<String> = collected
            .iter()
            .filter_map(|p| p.file_name()?.to_str().map(ToOwned::to_owned))
            .collect();
        assert_eq!(names, vec!["Ep 1.mp4", "Ep 2.MKV", "Ep 10.mkv"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
