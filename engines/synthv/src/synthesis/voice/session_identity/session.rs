use super::{Result, VoiceError};
use std::path::{Path, PathBuf};

pub const fn supports_session_import() -> bool {
    cfg!(all(windows, target_arch = "x86_64"))
}

/// Reads an explicitly selected session file and saves the derived condition
/// for this voice in RynthV's context file.
pub fn import_session_context(voice_name: &str, model_version: u8, path: &Path) -> Result<PathBuf> {
    super::validate_voice_name(voice_name)?;
    super::model_suffix(model_version)?;
    if path.as_os_str().is_empty() {
        return Err(VoiceError::new(
            "Select a local Synthesizer V Studio 2 session file first.",
        ));
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let field = super::persisted::read_session_field(path)
            .map_err(|error| VoiceError::new(format!("Could not read model context from the selected session file: {error}")))?
            .ok_or_else(|| {
                VoiceError::new(
                    "The selected session file does not contain a usable model context. Choose Get from original, a context file, or manual entry.",
                )
            })?;
        let field = zeroize::Zeroizing::new(field);
        let identity = super::derive_local_identity(&field, voice_name, model_version)?;
        drop(field);
        super::save_imported_identity(voice_name, model_version, identity)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        Err(VoiceError::new(
            "Importing local session files is supported only on Windows x64. On this platform, import a context file or enter it manually.",
        ))
    }
}
