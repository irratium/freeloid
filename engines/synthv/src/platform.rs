//! Platform paths for the embedded SynthV engine inside Freeloid.

use std::path::PathBuf;

/// Same user data root used by Freeloid's application assets.
pub fn data_root() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("FREELOID_DATA_DIR")
        .filter(|value| !value.is_empty())
    {
        return Ok(PathBuf::from(root));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA")) {
            return Ok(PathBuf::from(root).join("Freeloid"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
            return Ok(PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Freeloid"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
            return Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("freeloid"));
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .map(|directory| directory.join("freeloid-data"))
        .ok_or_else(|| "Could not determine Freeloid data directory".to_owned())
}

pub fn config_directory() -> Result<PathBuf, String> {
    data_root().map(|root| root.join("synthv"))
}

pub fn context_directory() -> Result<PathBuf, String> {
    config_directory()
}
