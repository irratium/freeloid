use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::fs::OpenOptionsExt,
    path::Path,
};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{OnlineContextSource, Result, VoiceError};

mod access;
mod memory;
mod native;
mod process;

use native::Handle;

// Supported Synthesizer V Studio 2.2.1 x64 executable.
// These offsets are used only after an exact binary digest match.
const EXECUTABLE_SHA256: [u8; 32] = [
    0x7d, 0x81, 0x04, 0x4d, 0xf4, 0x82, 0x7d, 0x21, 0xa1, 0xf2, 0x32, 0xd2, 0xeb, 0x42, 0xd3, 0x7d,
    0x5a, 0xc8, 0x76, 0x48, 0xab, 0xfb, 0x40, 0x6a, 0x34, 0xf0, 0x27, 0xe4, 0xe7, 0x4c, 0xa3, 0x5b,
];
const SESSION_SINGLETON_RVA: usize = 0x191cd28;

pub(super) fn sources() -> Result<Vec<OnlineContextSource>> {
    let mut sources = Vec::new();
    for process_id in process::candidate_process_ids()? {
        // Processes can exit or become inaccessible between snapshot and open.
        // Inaccessible/different-user/session entries must never be offered.
        let Ok(process) = Handle::process(process_id, false) else {
            continue;
        };
        if !access::same_user_and_session(&process).unwrap_or(false) {
            continue;
        }
        let Ok(path) = process::image_path(&process) else {
            continue;
        };
        sources.push(OnlineContextSource {
            process_id,
            label: format!(
                "Synthesizer V Studio · PID {process_id} · {}",
                path.display()
            ),
        });
    }
    sources.sort_by_key(|source| source.process_id);
    Ok(sources)
}

pub(super) fn read_field(process_id: u32) -> Result<Zeroizing<Vec<u8>>> {
    let process = Handle::process(process_id, true)?;
    if !access::same_user_and_session(&process)? {
        return Err(VoiceError::new(
            "Model context can only be imported from the original editor running in the current Windows user's session.",
        ));
    }
    let path = process::image_path(&process)?;
    // Keep this read-only handle alive through the read to deny file mutation
    // after version verification. No executable is started or modified.
    let _verified_executable = verify_executable(&path)?;
    let (base, size) = process::main_module(process_id, &path)?;
    if SESSION_SINGLETON_RVA + size_of::<u64>() > size {
        return Err(VoiceError::new("Original editor's main module range does not match a verified version."));
    }
    let slot = base
        .checked_add(SESSION_SINGLETON_RVA)
        .ok_or_else(|| VoiceError::new("Original editor's main module address is invalid."))?;
    let field = memory::session_field(&process, slot)?;
    // Revalidate the source while the same process handle remains alive.
    // Zeroizing drops field even when any of these checks fails.
    if process::main_module(process_id, &path)? != (base, size)
        || !access::same_user_and_session(&process)?
    {
        return Err(VoiceError::new(
            "Original editor process changed during import. Select the source again.",
        ));
    }
    Ok(field)
}

fn verify_executable(path: &Path) -> Result<File> {
    const FILE_SHARE_READ: u32 = 1;
    const MAXIMUM_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    if file.metadata()?.len() > MAXIMUM_EXECUTABLE_BYTES {
        return Err(VoiceError::new(
            "Selected original editor executable size is outside the supported range.",
        ));
    }
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
    }
    if hash.finalize()[..] != EXECUTABLE_SHA256 {
        return Err(VoiceError::new(
            "Context import is not supported for the selected original editor version. Currently, only verified Windows x64 version 2.2.1 is supported.",
        ));
    }
    Ok(file)
}
