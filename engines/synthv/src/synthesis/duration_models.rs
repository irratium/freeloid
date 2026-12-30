//! Shared duration models for SV2 voice banks that do not ship their own.
//!
//! Models are looked up in the user configuration directory and in the
//! resource bundles shipped with the application. Every `.dnni` file is
//! scanned when a voice is loaded; only a structurally compatible duration
//! graph is attached to that voice.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const MISSING: &str =
    "No compatible shared duration model was found in the configured or bundled models/duration directories.";

pub fn directory() -> Result<PathBuf, String> {
    crate::platform::config_directory().map(|root| root.join("models").join("duration"))
}

pub fn directories() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    roots.push(crate::synthesis::assets::duration_models());
    if let Ok(root) = crate::platform::config_directory() {
        roots.push(root.join("models").join("duration"));
        roots.push(root.join("models").join("duration-models"));
    }
    if let Ok(executable) = std::env::current_exe() {
        if let Some(directory) = executable.parent() {
            roots.push(directory.join("assets").join("duration"));
            if let Some(repository) = directory
                .parent()
                .and_then(Path::parent)
            {
                roots.push(repository.join("assets").join("duration"));
            }
        }
    }
    roots.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("duration"));
    roots.retain(|root| root.is_dir());
    roots.sort();
    roots.dedup();
    roots
}

pub fn has_shared_files() -> bool {
    directories()
        .iter()
        .any(|root| model_files(root).is_ok_and(|files| !files.is_empty()))
}

/// Every `.dnni` file below `root`, searched recursively. A missing `root` has none.
pub fn model_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    collect_models(root, &mut paths)?;
    paths.sort();
    Ok(paths)
}

fn collect_models(folder: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_models(&path, paths)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
        {
            paths.push(path);
        }
    }
    Ok(())
}
