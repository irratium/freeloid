//! Voice package configuration (`v6.yaml`) and model directory resolution.

use std::env;
use std::path::{Component, Path, PathBuf};

use crate::error::{fail, Result};
use crate::speakers::V6Registration;
use crate::util::{read_text, trim};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct V6Config {
    pub format_version: i32,
    pub bank_id: String,
    pub language_id: i32,
    pub model_directory: String,
}

impl V6Config {
    pub fn validate(&self) -> Result<()> {
        if self.format_version != 1 {
            return fail(format!(
                "Unsupported V6 package version {}.",
                self.format_version
            ));
        }
        if trim(&self.bank_id).is_empty() {
            return fail("v6.yaml requires bank_id.");
        }
        if self.language_id != 0 && self.language_id != 1 && self.language_id != 4 {
            return fail("V6 language_id must be 0 (JP), 1 (EN), or 4 (ZH).");
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct VoicePackage {
    pub location: String,
    pub config: V6Config,
    pub registration: V6Registration,
}

fn scalar(raw: &str) -> String {
    let value = trim(raw);
    if !value.is_empty() && (value.starts_with('"') || value.starts_with('\'')) {
        let quote = value.as_bytes()[0];
        let rest = &value[1..];
        if let Some(close) = rest.find(quote as char) {
            return rest[..close].to_owned();
        }
        return rest.to_owned();
    }
    let without_comment = match value.find(" #") {
        Some(index) => &value[..index],
        None => value,
    };
    trim(without_comment).to_owned()
}

fn integer(key: &str, value: &str) -> Result<i32> {
    // The reference uses std::stoi which requires the whole trimmed value to
    // be consumed; Rust's parse applies the same strict rule.
    value
        .parse::<i32>()
        .map_err(|_| crate::error::Error::new(format!("v6.yaml {key} must be an integer.")))
}

fn parse_config(text: &str) -> Result<V6Config> {
    let mut config = V6Config {
        format_version: 1,
        ..V6Config::default()
    };
    let mut any = false;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(first) = line.as_bytes().first() {
            if matches!(first, b' ' | b'\t' | b'#' | b'-') {
                continue;
            }
        }
        let Some(colon) = line.find(':') else {
            continue;
        };
        any = true;
        let key = trim(&line[..colon]);
        let value = scalar(&line[colon + 1..]);
        match key {
            "format_version" => config.format_version = integer(key, &value)?,
            "bank_id" => config.bank_id = value,
            "language_id" => config.language_id = integer(key, &value)?,
            "model_directory" => config.model_directory = value,
            _ => {}
        }
    }
    if !any {
        return fail("v6.yaml is empty.");
    }
    Ok(config)
}

/// Expands a leading `~` using `$HOME`.
pub fn expand_home(path: &str) -> String {
    if path == "~" || path.starts_with("~/") || path.starts_with("~\\") {
        let home = env::var("HOME").unwrap_or_default();
        let expanded = PathBuf::from(home);
        let rest = path[1..].find(|c| c != '/' && c != '\\');
        match rest {
            Some(offset) => {
                let offset = 1 + offset;
                expanded
                    .join(&path[offset..])
                    .to_string_lossy()
                    .into_owned()
            }
            None => expanded.to_string_lossy().into_owned(),
        }
    } else {
        path.to_owned()
    }
}

/// Lexically normalizes a path like `std::filesystem::path::lexically_normal`.
pub fn lexical_normal(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => parts.push(component),
            },
            other => parts.push(other),
        }
    }
    let mut result = PathBuf::new();
    for part in parts {
        result.push(part.as_os_str());
    }
    result
}

/// Makes a path absolute against the current directory and normalizes it.
pub fn absolute_normal(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().unwrap_or_default().join(path)
    };
    lexical_normal(&absolute)
}

impl VoicePackage {
    pub fn model_directory(&self) -> String {
        if trim(&self.config.model_directory).is_empty() {
            return self.location.clone();
        }
        let location = Path::new(&self.location);
        let base = if location.is_absolute() {
            location.to_path_buf()
        } else {
            env::current_dir().unwrap_or_default().join(location)
        };
        let mut full = lexical_normal(&base.join(expand_home(&self.config.model_directory)));
        // Drop a trailing filename-less component, matching reference behavior.
        if full.file_name().is_none() && full.parent().is_some() {
            if let Some(parent) = full.parent() {
                full = parent.to_path_buf();
            }
        }
        full.to_string_lossy().into_owned()
    }
}

/// Loads `v6.yaml` and `bank.json` for a voice package directory.
pub fn load_voice_package(directory: &str) -> Result<VoicePackage> {
    let location = directory.to_owned();
    let text = read_text(&Path::new(directory).join("v6.yaml"))?;
    let config = parse_config(&text)?;
    config.validate()?;
    let registration = V6Registration::read(Path::new(directory), &config.bank_id)?;
    Ok(VoicePackage {
        location,
        config,
        registration,
    })
}
