//! English CMU dictionary and bundled neural G2P model.
//!
//! Pronunciations are returned as uppercase ARPABET symbols without stress
//! digits (for example `hello` -> `["HH", "AH", "L", "OW"]`).

use anyhow::{Result, bail};
use std::{
    collections::HashMap,
    io::{Cursor, Read},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};
use tract_onnx::prelude::*;

const ENGLISH_CMU_XZ: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/embedded/english-cmudict.txt.xz"
));
const ENGLISH_G2P_XZ: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/embedded/english-g2p.onnx.xz"
));
const ENGLISH_GRAPHEMES: &str = include_str!("../assets/english-g2p-graphemes.txt");
const ENGLISH_PHONEMES: &str = include_str!("../assets/english-g2p-phonemes.txt");

fn decompress_xz(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut reader = lzma_rust2::XzReader::new(Cursor::new(bytes), false);
    let mut output = Vec::new();
    reader.read_to_end(&mut output)?;
    Ok(output)
}

struct EnglishG2p {
    model: Arc<TypedRunnableModel>,
    graphemes: HashMap<char, i32>,
    phonemes: HashMap<i32, String>,
}

impl EnglishG2p {
    fn load() -> Result<Self> {
        let model_bytes = decompress_xz(ENGLISH_G2P_XZ)?;
        let mut reader = Cursor::new(&model_bytes);
        let model = tract_onnx::onnx()
            .model_for_read(&mut reader)?
            .into_optimized()?
            .into_runnable()?;
        let graphemes = ENGLISH_GRAPHEMES
            .lines()
            .filter_map(|line| {
                let (index, value) = line.split_once(' ')?;
                Some((value.chars().next()?, index.parse().ok()?))
            })
            .collect();
        let phonemes = ENGLISH_PHONEMES
            .lines()
            .filter_map(|line| {
                let (index, phone) = line.split_once(' ')?;
                Some((index.parse().ok()?, phone.to_ascii_uppercase()))
            })
            .collect();
        Ok(Self {
            model,
            graphemes,
            phonemes,
        })
    }

    fn predict(&self, word: &str) -> Result<Vec<String>> {
        let source = word
            .chars()
            .filter_map(|character| self.graphemes.get(&character).copied())
            .collect::<Vec<_>>();
        if source.is_empty() {
            bail!("English G2P model cannot read {word:?}");
        }
        let source_tensor = Tensor::from_shape(&[1, source.len()], &source)?;
        let mut target = vec![2i32];
        let mut source_step = 0i32;
        while source_step < source.len() as i32 && target.len() < 48 {
            let target_tensor = Tensor::from_shape(&[1, target.len()], &target)?;
            let step_tensor = Tensor::from_shape(&[1], &[source_step])?;
            let outputs = self.model.run(tvec![
                source_tensor.clone().into(),
                target_tensor.into(),
                step_tensor.into(),
            ])?;
            let predicted = *outputs[0]
                .to_plain_array_view::<i32>()?
                .iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("English G2P model returned no output"))?;
            if predicted == 2 {
                source_step += 1;
            } else {
                target.push(predicted);
            }
        }
        target
            .into_iter()
            .skip(1)
            .map(|index| {
                self.phonemes.get(&index).cloned().ok_or_else(|| {
                    anyhow::anyhow!("English G2P model returned invalid phone {index}")
                })
            })
            .collect()
    }
}

fn english_g2p_model() -> Result<MutexGuard<'static, EnglishG2p>> {
    static MODEL: OnceLock<std::result::Result<Mutex<EnglishG2p>, String>> = OnceLock::new();
    let model = MODEL.get_or_init(|| {
        EnglishG2p::load()
            .map(Mutex::new)
            .map_err(|error| format!("failed to load bundled English G2P model: {error:#}"))
    });
    model
        .as_ref()
        .map_err(|error| anyhow::anyhow!(error.clone()))?
        .lock()
        .map_err(|_| anyhow::anyhow!("English G2P model lock is poisoned"))
}

fn english_dictionary() -> &'static HashMap<String, Vec<String>> {
    static DICTIONARY: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    DICTIONARY.get_or_init(|| {
        let dictionary = decompress_xz(ENGLISH_CMU_XZ)
            .expect("failed to decompress bundled English CMU dictionary");
        let dictionary = String::from_utf8_lossy(&dictionary);
        dictionary
            .lines()
            .filter_map(|line| {
                if line.starts_with(";;;") {
                    return None;
                }
                let (word, phones) = line.split_once("  ")?;
                let word = word
                    .split_once(" (")
                    .map_or(word, |(base, _)| base)
                    .to_ascii_lowercase();
                let phones = phones
                    .split_whitespace()
                    .map(|phone| {
                        phone
                            .trim_end_matches(|character: char| character.is_ascii_digit())
                            .to_ascii_uppercase()
                    })
                    .collect::<Vec<_>>();
                (!word.is_empty() && !phones.is_empty()).then_some((word, phones))
            })
            .fold(HashMap::new(), |mut dictionary, (word, phones)| {
                dictionary.entry(word).or_insert(phones);
                dictionary
            })
    })
}

/// Looks up a word in the bundled CMU pronunciation dictionary.
pub fn dictionary_pronunciation(word: &str) -> Option<Vec<String>> {
    let word = word.to_ascii_lowercase();
    english_dictionary().get(&word).cloned()
}

/// Predicts a pronunciation with the bundled neural English G2P model.
pub fn predict_pronunciation(word: &str) -> Result<Vec<String>> {
    english_g2p_model()?.predict(&word.to_ascii_lowercase())
}

/// Resolves a word through the CMU dictionary and falls back to the model.
pub fn word_pronunciation(word: &str) -> Result<Vec<String>> {
    if let Some(phones) = dictionary_pronunciation(word) {
        return Ok(phones);
    }
    predict_pronunciation(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_and_model_resolve_english_words() {
        assert_eq!(
            dictionary_pronunciation("hello").unwrap(),
            ["HH", "AH", "L", "OW"]
        );
        assert_eq!(word_pronunciation("hello").unwrap(), ["HH", "AH", "L", "OW"]);
        let predicted = predict_pronunciation("florbnicate").unwrap();
        assert!(!predicted.is_empty());
        assert!(
            predicted
                .iter()
                .all(|phone| phone.chars().all(|ch| ch.is_ascii_uppercase()))
        );
    }
}
