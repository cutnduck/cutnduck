//! Default places on disk.

use std::path::PathBuf;

/// Folder name used in the standard locations.
const APP: &str = "CutnDuck";

/// Where working sessions (audio blocks, crash recovery) live: the per-user local data
/// folder, never the temp folder (the system may empty it) or a roaming profile (it would be
/// copied around the network at every sign-in).
///
/// * Windows: `%LOCALAPPDATA%\CutnDuck`
/// * macOS: `~/Library/Caches/CutnDuck`
/// * Linux: `~/.cache/cutnduck`
pub fn session_root() -> PathBuf {
    if cfg!(target_os = "windows") {
        dirs::data_local_dir().map(|d| d.join(APP))
    } else if cfg!(target_os = "macos") {
        dirs::cache_dir().map(|d| d.join(APP))
    } else {
        dirs::cache_dir().map(|d| d.join(APP.to_lowercase()))
    }
    .unwrap_or_else(|| std::env::temp_dir().join(APP))
}

/// Where projects are saved by default: the person's own `Documents\CutnDuck`. Any other
/// folder, network drives included, works too.
pub fn default_projects_dir() -> PathBuf {
    dirs::document_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP)
}

/// The signed-in user's name, for "opened by …" notices.
pub fn user_name() -> String {
    ["USERNAME", "USER", "LOGNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "?".into())
}

/// This computer's name.
pub fn host_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
        })
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "?".into())
}

/// The person's own settings (favourites, export locations). Small files, so the roaming
/// profile on Windows is fine here, unlike for audio.
///
/// * Windows: `%APPDATA%\CutnDuck`
/// * macOS: `~/Library/Application Support/CutnDuck`
/// * Linux: `~/.config/cutnduck`
pub fn config_dir() -> PathBuf {
    let name = if cfg!(any(target_os = "windows", target_os = "macos")) {
        APP.to_string()
    } else {
        APP.to_lowercase()
    };
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(name)
}
