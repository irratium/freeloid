//! Attach a shared duration model to SV2 voice banks that do not contain one.

use super::{LoadedTree, inspect};
use crate::synthesis::{
    duration_models,
    stages::{compatible_duration::CompatibleDurationStage, duration::DurationStage},
    voice::{
        DURATION_ROOT_TYPE_ID, PhoneSet, PreparedModule, PreparedTree, Result, VoiceError,
        VoiceFamily,
        archive::Archive,
        format::FormatContext,
        preparation::{PreparedFile, PreparedModel},
    },
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Clone)]
pub(super) struct Candidate {
    pub path: PathBuf,
    pub tree: Arc<PreparedTree>,
}

struct CachedFile {
    modified: Option<SystemTime>,
    bytes: u64,
    models: Vec<Candidate>,
}

fn candidates() -> Result<Vec<Candidate>> {
    let mut paths = Vec::new();
    for root in duration_models::directories() {
        paths.extend(duration_models::model_files(&root)?);
    }
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedFile>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| VoiceError::new("Shared duration model cache is unavailable"))?;
    cache.retain(|path, _| paths.contains(path));
    let mut models = Vec::new();
    let mut failure = None;
    for path in paths {
        let metadata = fs::metadata(&path)?;
        let modified = metadata.modified().ok();
        if let Some(cached) = cache.get(&path)
            && cached.modified == modified
            && cached.bytes == metadata.len()
        {
            models.extend(cached.models.iter().cloned());
            continue;
        }
        match read(&path) {
            Ok(prepared) => {
                models.extend(prepared.iter().cloned());
                cache.insert(
                    path,
                    CachedFile {
                        modified,
                        bytes: metadata.len(),
                        models: prepared,
                    },
                );
            }
            Err(error) => failure = Some(error),
        }
    }
    if models.is_empty()
        && let Some(error) = failure
    {
        return Err(error);
    }
    Ok(models)
}

fn read(path: &Path) -> Result<Vec<Candidate>> {
    let archive = Arc::new(Archive::load(path, &FormatContext::dnni_v3())?);
    let (file, trees) = inspect::file(path, &archive)?;
    let mut prepared = Vec::new();
    for (summary, source) in file.graphs.iter().zip(&trees) {
        if summary.role != "duration" {
            continue;
        }
        let tree = match source {
            LoadedTree::Indexed(graph) => PreparedTree::prepare(Arc::clone(&archive), graph)?,
            LoadedTree::Embedded { resource_index } => {
                PreparedTree::prepare_embedded(&archive.read(*resource_index, None)?)?
            }
        };
        if CompatibleDurationStage::validate(&tree).is_err()
            && DurationStage::prepare(&tree, 0).is_err()
        {
            continue;
        }
        prepared.push(Candidate {
            path: path.to_owned(),
            tree: Arc::new(tree),
        });
    }
    Ok(prepared)
}

fn tables(tree: &PreparedTree) -> Vec<&PhoneSet> {
    tree.nodes()
        .iter()
        .filter_map(|node| match &node.module {
            PreparedModule::PhoneSet(table) => Some(table),
            _ => None,
        })
        .collect()
}

/// The shared duration model must cover the voice's own pitch-model tables.
fn covers_pitch_tables(pitch: &PreparedTree, duration: &PreparedTree) -> bool {
    let required = tables(pitch);
    let available = tables(duration);
    if required.is_empty() {
        return true;
    }
    required.iter().all(|source| {
        available
            .iter()
            .find(|target| target.name == source.name)
            .is_some_and(|target| {
                source.symbols.iter().all(|symbol| {
                    source
                        .lookup(symbol)
                        .zip(target.lookup(symbol))
                        .is_some_and(|(left, right)| {
                            left.class == right.class
                                && left.mapped_symbol == right.mapped_symbol
                        })
                })
            })
    })
}

fn structural_match(family: VoiceFamily, duration: &PreparedTree) -> bool {
    let Ok(root) = duration.node(duration.root_index()) else {
        return false;
    };
    match family {
        VoiceFamily::Sv2 => {
            root.type_id == DURATION_ROOT_TYPE_ID
                && root.children.len() == 14
                && DurationStage::prepare(duration, 0).is_ok()
        }
        VoiceFamily::Sv2Compatible => CompatibleDurationStage::validate(duration).is_ok(),
        VoiceFamily::Sv1 => false,
    }
}

fn matches(family: VoiceFamily, pitch: &PreparedTree, duration: &PreparedTree) -> bool {
    structural_match(family, duration) && covers_pitch_tables(pitch, duration)
}

fn version_major(config: &super::super::config::VoiceConfiguration) -> Option<u32> {
    config
        .version
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
}

/// Prefer purpose-built shared models when they are structurally compatible.
fn preference(path: &Path, config: &super::super::config::VoiceConfiguration) -> u8 {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let major = version_major(config).unwrap_or(0);
    let choir = !config.speakers.is_empty();
    if choir {
        if major >= 205 && name == "duration_choir_205" {
            return 120;
        }
        if major < 205 && name == "duration_choir" {
            return 120;
        }
        if name.starts_with("duration_choir_205") {
            return 70;
        }
        if name.starts_with("duration_choir") {
            return 80;
        }
    }
    if major >= 205 {
        if name == "duration_ai2_205" {
            return 100;
        }
        if name == "duration_ai2" {
            return 80;
        }
    } else {
        if name == "duration_ai2" {
            return 100;
        }
        if name == "duration_ai2_205" {
            return 90;
        }
    }
    if name == "duration_ai" {
        return 10;
    }
    0
}

/// Attach a shared duration model when the voice has no compatible local one.
pub(super) fn attach(
    files: &mut Vec<PreparedFile>,
    family: VoiceFamily,
    config: &super::super::config::VoiceConfiguration,
) -> Result<()> {
    if !matches!(family, VoiceFamily::Sv2 | VoiceFamily::Sv2Compatible) {
        return Ok(());
    }
    let pitch = files
        .iter()
        .flat_map(|file| &file.trees)
        .find(|model| model.role == "f0")
        .map(|model| Arc::clone(&model.tree));
    let Some(pitch) = pitch else {
        return Ok(());
    };
    // Remove local duration graphs that are structurally incompatible with
    // this voice so they cannot conflict with a compatible shared model.
    for file in files.iter_mut() {
        file.trees.retain(|model| {
            model.role != "duration" || matches(family, pitch.as_ref(), model.tree.as_ref())
        });
    }
    if files
        .iter()
        .flat_map(|file| &file.trees)
        .any(|model| model.role == "duration")
    {
        return Ok(());
    }

    let shared = candidates()?;
    let mut matching: Vec<_> = shared
        .iter()
        .filter(|candidate| matches(family, pitch.as_ref(), candidate.tree.as_ref()))
        .collect();
    matching.sort_by_key(|candidate| {
        std::cmp::Reverse((
            preference(&candidate.path, config),
            candidate.path.file_name().map(|name| name.to_os_string()).unwrap_or_default(),
        ))
    });
    let chosen = matching
        .into_iter()
        .next()
        .or_else(|| {
            shared
                .iter()
                .filter(|candidate| structural_match(family, candidate.tree.as_ref()))
                .max_by_key(|candidate| preference(&candidate.path, config))
        })
        .cloned()
        .ok_or_else(|| VoiceError::new(duration_models::MISSING))?;
    files.push(PreparedFile {
        name: chosen.path.display().to_string(),
        trees: vec![PreparedModel {
            role: "duration",
            tree: chosen.tree,
        }],
    });
    Ok(())
}
