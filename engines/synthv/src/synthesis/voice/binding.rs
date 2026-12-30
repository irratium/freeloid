use super::{VoiceAvailability, VoiceCatalog, VoiceCatalogEntry};
use crate::{model::singer_database, synthesis::settings::VoiceSelection};
use serde_json::Value;

impl VoiceCatalogEntry {
    pub fn selection(&self) -> VoiceSelection {
        VoiceSelection {
            database_id: self.database_id.clone(),
            revision: self.revision,
        }
    }
}

impl VoiceCatalog {
    pub fn entry(&self, selection: &VoiceSelection) -> Option<&VoiceCatalogEntry> {
        self.entries
            .iter()
            .find(|e| e.database_id == selection.database_id && e.revision == selection.revision)
    }

    pub fn resolve(
        &self,
        track: &Value,
        instance: &Value,
    ) -> Result<Option<VoiceSelection>, String> {
        let database = singer_database(track, instance)
            .as_object()
            .ok_or("Voice database must be an object")?;
        let text = |key| -> Result<&str, String> {
            match database.get(key) {
                None => Ok(""),
                Some(Value::String(s)) => Ok(s),
                _ => Err(format!("Voice database.{key} must be a string")),
            }
        };
        let id = text("id")?;
        let name = text("name")?;
        if id.is_empty() && name.is_empty() {
            return Ok(None);
        }
        let version = text("version")?;
        let revision = if version.is_empty() || version == "-2" {
            None
        } else {
            Some(
                version
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid voice version: {version}"))?,
            )
        };
        let matches: Vec<_> = self
            .entries
            .iter()
            .filter(|e| {
                (id.is_empty() || e.database_id == id)
                    && (name.is_empty() || e.display_name == name)
                    && revision.is_none_or(|r| e.revision == r)
            })
            .collect();
        if id.is_empty()
            && matches.iter().any(|e| {
                matches
                    .first()
                    .is_some_and(|first| first.database_id != e.database_id)
            })
        {
            return Err(format!("Multiple voices named {name} were found; select the voice for this track again"));
        }
        let entry = matches
            .into_iter()
            .max_by_key(|e| (e.availability.is_loadable(), e.revision))
            .ok_or_else(|| {
                format!(
                    "Could not find voice {} (version {}). Check the databases directory.",
                    if name.is_empty() { id } else { name },
                    if version.is_empty() {
                        "default"
                    } else {
                        version
                    }
                )
            })?;
        if let VoiceAvailability::Unsupported(reason) = &entry.availability {
            return Err(format!(
                "Voice {} (version {}) is unavailable: {reason}",
                entry.display_name, entry.revision,
            ));
        }
        Ok(Some(entry.selection()))
    }
}
