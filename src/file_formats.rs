use super::*;

mod legacy;
mod midi;
mod project_formats;
mod ust;
mod xml;

pub(super) use midi::import_midi_bytes;
pub(crate) use midi::{export_midi, export_vsq};
pub(crate) use project_formats::export_ccs;
pub(crate) use project_formats::export_musicxml;
pub(crate) use project_formats::export_ppsf;
pub(crate) use project_formats::export_s5p;
pub(crate) use project_formats::export_svp;
pub(crate) use project_formats::export_tlp;
pub(crate) use project_formats::export_ufdata;
pub(crate) use project_formats::export_vpr;
pub(crate) use project_formats::export_vsqx;
pub(super) use project_formats::parse_vsqx;
pub(crate) use ust::export_ust;
pub(crate) use ust::export_ustx;
#[cfg(test)]
pub(super) use ust::{parse_ust, parse_ustx};
pub(super) use ust::{parse_ust_bytes, parse_ustx_at};

pub(crate) use legacy::export_dv;
pub(crate) use legacy::export_tssln;
pub(crate) use legacy::export_vspx;
use legacy::{decode_vspx, parse_dv, parse_tssln, parse_vspx};
use midi::parse_vsq_midi;
#[cfg(test)]
pub(super) fn import_ufdata_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_ufdata(bytes)
}
#[cfg(test)]
pub(super) fn parse_musicxml_for_test(text: &str) -> Result<Project, String> {
    project_formats::parse_musicxml(text)
}
#[cfg(test)]
pub(super) fn import_s5p_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_s5p(bytes)
}
#[cfg(test)]
pub(super) fn import_svp_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_svp(bytes)
}
#[cfg(test)]
pub(super) fn import_tlp_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_tlp(bytes)
}
#[cfg(test)]
pub(super) fn parse_ccs_for_test(text: &str) -> Result<Project, String> {
    project_formats::parse_ccs(text)
}
#[cfg(test)]
pub(super) fn import_vpr_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_vpr(bytes)
}
#[cfg(test)]
pub(super) fn import_ppsf_bytes(bytes: &[u8]) -> Result<Project, String> {
    project_formats::parse_ppsf(bytes)
}
#[cfg(test)]
pub(super) fn import_vsq_bytes(bytes: &[u8]) -> Result<Project, String> {
    midi::parse_vsq_midi(bytes)
}
#[cfg(test)]
pub(super) fn parse_vspx_for_test(text: &str) -> Result<Project, String> {
    legacy::parse_vspx(text)
}
#[cfg(test)]
pub(super) fn import_tssln_bytes(bytes: &[u8]) -> Result<Project, String> {
    legacy::parse_tssln(bytes)
}
#[cfg(test)]
pub(super) fn import_dv_bytes(bytes: &[u8]) -> Result<Project, String> {
    legacy::parse_dv(bytes)
}
use project_formats::{
    parse_ccs, parse_musicxml, parse_ppsf, parse_s5p, parse_svp, parse_tlp, parse_ufdata, parse_vpr,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FormatKind {
    Loid,
    Ustx,
    Ust,
    Vsqx,
    Svp,
    Vpr,
    S5p,
    MusicXml,
    Ccs,
    Tlp,
    Ppsf,
    Vsq,
    Midi,
    UfData,
    Dv,
    Tssln,
    Vspx,
}

pub(super) struct FormatSpec {
    pub(super) kind: FormatKind,
    pub(super) name: &'static str,
    pub(super) extensions: &'static [&'static str],
    pub(super) container: &'static str,
    pub(super) export: fn(&Project) -> Result<Vec<u8>, String>,
}

pub(super) const FORMAT_REGISTRY: &[FormatSpec] = &[
    FormatSpec {
        kind: FormatKind::Loid,
        name: "Freeloid Project",
        extensions: &["loid"],
        container: "YAML",
        export: export_loid,
    },
    FormatSpec {
        kind: FormatKind::Ustx,
        name: "OpenUtau Project",
        extensions: &["ustx"],
        container: "YAML",
        export: export_ustx,
    },
    FormatSpec {
        kind: FormatKind::Ust,
        name: "UTAU Sequence",
        extensions: &["ust"],
        container: "INI text",
        export: export_ust,
    },
    FormatSpec {
        kind: FormatKind::Vsqx,
        name: "VOCALOID VSQX",
        extensions: &["vsqx"],
        container: "XML",
        export: export_vsqx,
    },
    FormatSpec {
        kind: FormatKind::Svp,
        name: "Synthesizer V SVP",
        extensions: &["svp"],
        container: "JSON",
        export: export_svp,
    },
    FormatSpec {
        kind: FormatKind::Vpr,
        name: "VOCALOID VPR",
        extensions: &["vpr"],
        container: "ZIP / JSON",
        export: export_vpr,
    },
    FormatSpec {
        kind: FormatKind::S5p,
        name: "Synthesizer V S5P",
        extensions: &["s5p"],
        container: "JSON",
        export: export_s5p,
    },
    FormatSpec {
        kind: FormatKind::MusicXml,
        name: "MusicXML Score",
        extensions: &["musicxml", "xml"],
        container: "XML",
        export: export_musicxml,
    },
    FormatSpec {
        kind: FormatKind::Ccs,
        name: "CeVIO CCS",
        extensions: &["ccs"],
        container: "XML",
        export: export_ccs,
    },
    FormatSpec {
        kind: FormatKind::Tlp,
        name: "TuneLab TLP",
        extensions: &["tlp"],
        container: "JSON",
        export: export_tlp,
    },
    FormatSpec {
        kind: FormatKind::Ppsf,
        name: "Piapro Studio PPSF",
        extensions: &["ppsf"],
        container: "ZIP / JSON",
        export: export_ppsf,
    },
    FormatSpec {
        kind: FormatKind::Vsq,
        name: "VOCALOID VSQ",
        extensions: &["vsq"],
        container: "MIDI + VSQ text",
        export: export_vsq,
    },
    FormatSpec {
        kind: FormatKind::Midi,
        name: "MIDI Sequence",
        extensions: &["mid", "midi"],
        container: "Standard MIDI",
        export: export_midi,
    },
    FormatSpec {
        kind: FormatKind::UfData,
        name: "UtaFormatix UFData",
        extensions: &["ufdata"],
        container: "JSON",
        export: export_ufdata,
    },
    FormatSpec {
        kind: FormatKind::Dv,
        name: "Dreamtonics DV",
        extensions: &["dv"],
        container: "Binary",
        export: export_dv,
    },
    FormatSpec {
        kind: FormatKind::Tssln,
        name: "VoiSona TSSln",
        extensions: &["tssln"],
        container: "JUCE ValueTree",
        export: export_tssln,
    },
    FormatSpec {
        kind: FormatKind::Vspx,
        name: "VOCALOID VSPX",
        extensions: &["vspx"],
        container: "XML",
        export: export_vspx,
    },
];

pub(super) fn format_for_extension(extension: &str) -> Option<&'static FormatSpec> {
    FORMAT_REGISTRY.iter().find(|format| {
        format
            .extensions
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(extension))
    })
}

pub(super) fn export_for_extension(extension: &str, project: &Project) -> Result<Vec<u8>, String> {
    let format = format_for_extension(extension)
        .ok_or_else(|| format!("No project exporter registered for .{extension}"))?;
    if format.container.is_empty() {
        return Err(format!("No container registered for .{extension}"));
    }
    (format.export)(project)
}

fn export_loid(project: &Project) -> Result<Vec<u8>, String> {
    let mut project = project.clone();
    for track in &mut project.tracks {
        track.voicebank_path = None;
    }
    serde_yaml::to_string(&project)
        .map(String::into_bytes)
        .map_err(|error| error.to_string())
}

pub(super) enum LoadedFile {
    Project(Project),
    Audio {
        duration_ms: f64,
        waveform: Vec<[f32; 2]>,
    },
}

pub(super) fn load_file(path: &Path) -> Result<LoadedFile, String> {
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    if AUDIO_VIDEO_EXTENSIONS
        .iter()
        .any(|item| extension.eq_ignore_ascii_case(item))
    {
        return audio::inspect_audio(path).map(|(duration_ms, waveform)| LoadedFile::Audio {
            duration_ms,
            waveform,
        });
    }
    let format = format_for_extension(extension).map(|format| format.kind);
    let project = match format {
        Some(FormatKind::Loid) => fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|text| Project::from_loid(&text)),
        Some(FormatKind::Ustx) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| decode_text_file(&bytes))
            .and_then(|text| parse_ustx_at(&text, path.parent())),
        Some(FormatKind::Ust) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_ust_bytes(&bytes)),
        Some(FormatKind::Vsqx) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| decode_text_file(&bytes))
            .and_then(|text| parse_vsqx(&text)),
        Some(FormatKind::Svp) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_svp(&bytes)),
        Some(FormatKind::Vpr) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_vpr(&bytes)),
        Some(FormatKind::S5p) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_s5p(&bytes)),
        Some(FormatKind::MusicXml) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| decode_text_file(&bytes))
            .and_then(|text| parse_musicxml(&text)),
        Some(FormatKind::Ccs) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| decode_text_file(&bytes))
            .and_then(|text| parse_ccs(&text)),
        Some(FormatKind::Tlp) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_tlp(&bytes)),
        Some(FormatKind::Ppsf) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_ppsf(&bytes)),
        Some(FormatKind::Vsq) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_vsq_midi(&bytes)),
        Some(FormatKind::Midi) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| import_midi_bytes(&bytes).map_err(|error| error.to_string())),
        Some(FormatKind::UfData) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_ufdata(&bytes)),
        Some(FormatKind::Dv) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_dv(&bytes)),
        Some(FormatKind::Tssln) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_tssln(&bytes)),
        Some(FormatKind::Vspx) => fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| decode_vspx(&bytes))
            .and_then(|text| parse_vspx(&text)),
        None => {
            return audio::inspect_audio(path)
                .map(|(duration_ms, waveform)| LoadedFile::Audio {
                    duration_ms,
                    waveform,
                })
                .map_err(|error| format!("Unsupported file type .{extension}: {error}"));
        }
    }?;
    Ok(LoadedFile::Project(project))
}

fn decode_text_file(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        let little_endian = bytes[0] == 0xFF;
        let words = bytes[2..]
            .chunks_exact(2)
            .map(|pair| {
                if little_endian {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect::<Vec<_>>();
        return Ok(String::from_utf16_lossy(&words));
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(text.trim_start_matches('\u{feff}').to_owned());
    }
    let encoding = bytes
        .split(|byte| *byte == b'\n')
        .take(10)
        .filter_map(|line| std::str::from_utf8(line).ok())
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            let marker = lower.find("encoding")?;
            let tail = &line[marker + "encoding".len()..];
            let quote = tail.find(['\'', '"'])?;
            let tail = &tail[quote + 1..];
            let end = tail.find(['\'', '"'])?;
            Some(tail[..end].to_owned())
        })
        .and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes()))
        .unwrap_or(encoding_rs::SHIFT_JIS);
    Ok(encoding.decode(bytes).0.into_owned())
}
