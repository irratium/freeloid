//! Identity conditioning from explicitly imported model contexts.
//!
//! This value is an acoustic model input, not a generated note seed. Raw session
//! and platform identifiers must remain private and must never enter reports.

mod imported;
mod online;
#[cfg(windows)]
mod persisted;
mod platform;
mod session;

#[cfg(windows)]
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use zeroize::Zeroize;

use super::{Result, VoiceError};

pub use online::{
    OnlineContextSource, import_online_context, online_context_sources, supports_online_import,
};
pub use session::{import_session_context, supports_session_import};

/// Voice preparation only reads contexts explicitly saved in RynthV.
pub fn saved_identity(voice_name: &str, model_version: u8) -> Result<u64> {
    validate_voice_name(voice_name)?;
    model_suffix(model_version)?;
    if let Some(identity) = imported::read(voice_name, model_version)? {
        return Ok(identity);
    }
    Err(VoiceError::new(format!(
        "No imported model context found for voice bank {voice_name} (model version {model_version}). Import this voice bank's model context first."
    )))
}

/// Returns the explicitly imported context when present, otherwise uses the
/// neutral all-zero condition so the voice remains usable on platforms where
/// an original editor context cannot be imported.
pub fn synthesis_identity(voice_name: &str, model_version: u8) -> Result<u64> {
    validate_voice_name(voice_name)?;
    model_suffix(model_version)?;
    Ok(imported::read(voice_name, model_version)?.unwrap_or(0))
}

/// Explicitly stores a condition derived from a selected session file or a
/// running session. Only the model value, voice name, model generation and a machine-
/// condition fingerprint are saved. This function does not inspect or contact
/// the original editor.
pub fn save_imported_identity(
    voice_name: &str,
    model_version: u8,
    identity: u64,
) -> Result<PathBuf> {
    validate_voice_name(voice_name)?;
    model_suffix(model_version)?;
    imported::save_bound(voice_name, model_version, identity)
}

/// Explicitly copies only the selected voice and model generation from a context
/// file. The saved condition is portable and does not retain a source-machine
/// fingerprint. No identity is invented or derived from another record.
pub fn import_context_file(voice_name: &str, model_version: u8, path: &Path) -> Result<PathBuf> {
    validate_voice_name(voice_name)?;
    model_suffix(model_version)?;
    let identity = imported::read_source(voice_name, model_version, path)?;
    save_manual_identity(voice_name, model_version, identity)
}

/// Saves an explicitly supplied, already derived model condition for this voice.
pub fn save_manual_identity(voice_name: &str, model_version: u8, identity: u64) -> Result<PathBuf> {
    validate_voice_name(voice_name)?;
    model_suffix(model_version)?;
    imported::save_manual(voice_name, model_version, identity)
}

/// Parses the complete unsigned model condition without rounding or truncation.
/// Errors deliberately never include the input value.
pub fn parse_identity(text: &str) -> Result<u64> {
    let text = text.trim();
    let (digits, radix) = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .map_or((text, 10), |digits| (digits, 16));
    if digits.is_empty()
        || !digits.bytes().all(|byte| match radix {
            16 => byte.is_ascii_hexdigit(),
            _ => byte.is_ascii_digit(),
        })
    {
        return Err(VoiceError::new(
            "Model identity must be a complete unsigned 64-bit integer in decimal or 0x-prefixed hexadecimal.",
        ));
    }
    u64::from_str_radix(digits, radix)
        .map_err(|_| VoiceError::new("Model identity is outside the unsigned 64-bit integer range."))
}

fn validate_voice_name(voice_name: &str) -> Result<()> {
    if voice_name.trim().is_empty() {
        return Err(VoiceError::new(
            "A voice name is required for identity conditioning",
        ));
    }
    Ok(())
}

/// Computes the model input from an existing local session field. This does not
/// create, repair or validate a software license.
///
/// The field must be the original descriptor identity; a file path, voice UUID,
/// display name, authentication token or invented fallback is not equivalent.
#[cfg(windows)]
fn derive_local_identity(session_field: &[u8], voice_name: &str, model_version: u8) -> Result<u64> {
    if session_field.is_empty() {
        return Err(VoiceError::new(
            "The installed voice session identity is unavailable",
        ));
    }
    validate_voice_name(voice_name)?;
    let mut machine = platform::machine_identity()?;
    let mut hash = Sha256::new();
    hash.update(session_field);
    hash.update(machine.as_bytes());
    machine.zeroize();
    hash.update(voice_name.as_bytes());
    hash.update(model_suffix(model_version)?);
    let digest = hash.finalize();
    Ok(u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("SHA-256 has eight prefix bytes"),
    ))
}

fn model_suffix(model_version: u8) -> Result<&'static [u8]> {
    // Compatibility models use ASCII v1 and second-generation models use v2
    // before the same SHA-256 derivation.
    match model_version {
        1 => Ok(b"v1"),
        2 => Ok(b"v2"),
        _ => Err(VoiceError::new("Unsupported model identity generation")),
    }
}
