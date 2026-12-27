use crate::phones::PhoneSet;
use anyhow::{Result, bail};
use std::{
    collections::HashMap,
    sync::OnceLock,
};

const ROMAJI: &str = include_str!("../assets/clf-data/japanese-romaji-dict.txt");
const HIRAGANA: &str = include_str!("../assets/clf-data/japanese-hira2romaji-dict.txt");
const KATAKANA: &str = include_str!("../assets/clf-data/japanese-kata2romaji-dict.txt");
const SMALL_KANA: &str = include_str!("../assets/clf-data/japanese-sute2romaji-dict.txt");

struct JapaneseDictionary {
    romaji: HashMap<String, Vec<String>>,
    kana: HashMap<char, String>,
    small_kana: HashMap<char, String>,
}

fn parse_rows(text: &str) -> impl Iterator<Item = (&str, Vec<&str>)> {
    text.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let key = fields.next()?;
        (!key.starts_with('#')).then(|| (key, fields.collect()))
    })
}

fn dictionary() -> &'static JapaneseDictionary {
    static DICTIONARY: OnceLock<JapaneseDictionary> = OnceLock::new();
    DICTIONARY.get_or_init(|| {
        let romaji: HashMap<_, _> = parse_rows(ROMAJI)
            .map(|(key, phones)| {
                (
                    key.to_owned(),
                    phones.into_iter().map(str::to_owned).collect(),
                )
            })
            .collect();
        let kana = [HIRAGANA, KATAKANA]
            .into_iter()
            .flat_map(parse_rows)
            .filter_map(|(kana, fields)| {
                let [romaji] = fields.as_slice() else {
                    return None;
                };
                let mut chars = kana.chars();
                Some((chars.next()?, (*romaji).to_owned()))
            })
            .collect();
        let small_kana = parse_rows(SMALL_KANA)
            .filter_map(|(kana, fields)| {
                let [romaji] = fields.as_slice() else {
                    return None;
                };
                let mut chars = kana.chars();
                Some((chars.next()?, (*romaji).to_owned()))
            })
            .collect();
        JapaneseDictionary {
            romaji,
            kana,
            small_kana,
        }
    })
}

fn kana_to_romaji(text: &str, dictionary: &JapaneseDictionary) -> Option<String> {
    let mut result = String::new();
    for kana in text.chars() {
        if kana.is_ascii_alphabetic() {
            result.push(kana.to_ascii_lowercase());
            continue;
        }
        if let Some(romaji) = dictionary.kana.get(&kana) {
            result.push_str(romaji);
            continue;
        }
        let small = dictionary.small_kana.get(&kana)?;
        if matches!(small.as_str(), "a" | "i" | "u" | "e" | "o")
            && result.ends_with(['a', 'i', 'u', 'e', 'o'])
        {
            let glide = result == "i" && small == "e";
            result.pop();
            if glide {
                result.push('y');
            }
            result.push_str(small);
        } else if small.len() == 2 && small.starts_with('y') && result.ends_with('i') {
            result.pop();
            if !result.ends_with("sh") && !result.ends_with("ch") && !result.ends_with('j') {
                result.push('y');
            }
            result.push(small.chars().last()?);
        } else {
            result.push_str(small);
        }
    }
    Some(result)
}

/// Compatibility fallback for UTAU notes that clip a Japanese syllable at the
/// end of the lyric (`bok`, `des`, `いs`): after a parsed prefix, keep a
/// trailing single consonant or two-letter yoon/affricate consonant.
fn clipped_japanese_consonant(remainder: &str) -> Option<&str> {
    ["ch", "sh", "ts", "ky", "gy", "ny", "hy", "by", "py", "ry"]
        .into_iter()
        .find(|consonant| remainder == *consonant)
        .or_else(|| {
            (remainder.len() == 1
                && remainder
                    .as_bytes()
                    .first()
                    .is_some_and(|byte| byte.is_ascii_alphabetic()))
            .then_some(remainder)
        })
}

fn dictionary_phones(key: &str, dictionary: &JapaneseDictionary) -> Option<Vec<String>> {
    let key = normalize_romaji(key);
    if key.is_empty() {
        return None;
    }
    if let Some(phones) = dictionary.romaji.get(&key) {
        return Some(phones.clone());
    }
    let mut output = Vec::new();
    let mut offset = 0;
    while offset < key.len() {
        let Some((end, phones)) = dictionary
            .romaji
            .iter()
            .filter(|(word, _)| key[offset..].starts_with(word.as_str()))
            .max_by_key(|(word, _)| word.len())
        else {
            if output.is_empty() {
                return None;
            }
            let remainder = &key[offset..];
            let consonant = clipped_japanese_consonant(remainder)?;
            output.push(consonant.to_owned());
            offset += consonant.len();
            continue;
        };
        output.extend(phones.iter().cloned());
        offset += end.len();
    }
    (!output.is_empty()).then_some(output)
}

fn normalize_romaji(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|character| match character {
            'a'..='z' => Some(character),
            'ａ'..='ｚ' => char::from_u32(character as u32 - 'ａ' as u32 + 'a' as u32),
            value
                if value.is_whitespace()
                    || matches!(value, '-' | '_' | '\'' | '’' | '.' | '・' | '･') =>
            {
                None
            }
            value => Some(value),
        })
        .collect()
}

fn normalize_japanese_lyric(text: &str) -> String {
    text.trim()
        .trim_end_matches(|character| matches!(character, '↑' | '↓' | '→' | '←'))
        .trim()
        .to_owned()
}

/// Resolve Japanese lyrics through SynthV's bundled CLF pronunciation tables.
/// The returned phones are checked against the selected model's inventory.
pub fn japanese_phones(lyric: &str, set: &PhoneSet) -> Result<Vec<String>> {
    let lyric = normalize_japanese_lyric(lyric);
    if lyric.is_empty() {
        bail!("SynthV note lyric is empty");
    }
    let explicit: Vec<String> = lyric.split_whitespace().map(str::to_owned).collect();
    if explicit.iter().all(|phone| set.index(phone).is_ok()) {
        return Ok(explicit);
    }
    let dictionary = dictionary();
    let key = kana_to_romaji(&lyric, dictionary).unwrap_or_else(|| lyric.clone());
    let phones = dictionary_phones(&key, dictionary)
        .or_else(|| dictionary_phones(&lyric, dictionary))
        .ok_or_else(|| {
            anyhow::anyhow!("SynthV Japanese dictionary has no pronunciation for {lyric:?}")
        })?;
    for phone in &phones {
        set.index(phone)?;
    }
    Ok(phones)
}

/// Resolve explicit model phonemes for languages without a bundled G2P lexicon.
/// ARPABET stress digits are ignored, and symbols are matched case-insensitively.
pub fn explicit_phones(lyric: &str, set: &PhoneSet) -> Result<Vec<String>> {
    let tokens = lyric
        .split(|character: char| character.is_whitespace() || matches!(character, ',' | '|'))
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    if tokens.is_empty() {
        bail!("SynthV phoneme input is empty");
    }
    tokens
        .into_iter()
        .map(|token| {
            let token = token.trim_matches(['[', ']', '/', '"', '\'', '.']);
            let token = token
                .strip_suffix(['0', '1', '2', '3', '4', '5'])
                .unwrap_or(token);
            let exact = set.symbols.iter().find(|phone| phone.as_str() == token);
            let insensitive = set
                .symbols
                .iter()
                .find(|phone| phone.eq_ignore_ascii_case(token));
            exact
                .or(insensitive)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("unknown phoneme {token:?} in {}", set.name))
        })
        .collect()
}

fn symbol(set: &PhoneSet, candidate: &str) -> Option<String> {
    set.symbols
        .iter()
        .find(|phone| phone.eq_ignore_ascii_case(candidate))
        .cloned()
}

fn english_phone_candidates(phone: &str) -> Vec<&str> {
    match phone {
        "AA" | "0" => vec!["AA", "aa", "A", "ao"],
        "AE" => vec!["AE", "ae", "{"],
        "AH" | "@" => vec!["AH", "ah", "V", "@"],
        "AO" => vec!["AO", "ao", "O"],
        "AW" | "aU" => vec!["AW", "aw", "aU"],
        "AY" | "aI" => vec!["AY", "ay", "aI"],
        "CH" | "tS" => vec!["CH", "ch", "tS"],
        "DH" | "D" => vec!["DH", "dh", "D"],
        "EH" | "E" => vec!["EH", "eh", "E"],
        "ER" | "3" | "@`" => vec!["ER", "er", "@`", "3"],
        "EY" | "eI" => vec!["EY", "ey", "eI"],
        "HH" | "h" => vec!["HH", "hh", "h"],
        "IH" | "I" => vec!["IH", "ih", "I"],
        "IY" | "i" => vec!["IY", "iy", "i"],
        "JH" | "dZ" => vec!["JH", "jh", "dZ"],
        "NG" | "N" => vec!["NG", "ng", "N"],
        "OW" | "oU" => vec!["OW", "ow", "oU"],
        "OY" | "OI" => vec!["OY", "oy", "OI"],
        "SH" | "S" => vec!["SH", "sh", "S"],
        "TH" | "T" => vec!["TH", "th", "T"],
        "UH" | "U" => vec!["UH", "uh", "U"],
        "UW" | "u" => vec!["UW", "uw", "u"],
        "ZH" | "Z" => vec!["ZH", "zh", "Z"],
        consonant => vec![consonant],
    }
}

fn english_symbol(set: &PhoneSet, phone: &str, word: &str) -> Result<String> {
    let candidates = english_phone_candidates(phone);
    candidates
        .iter()
        .find_map(|candidate| {
            set.symbols
                .iter()
                .find(|symbol| symbol.as_str() == *candidate)
                .cloned()
        })
        .or_else(|| {
            candidates.iter().find_map(|candidate| {
                set.symbols
                    .iter()
                    .find(|symbol| symbol.eq_ignore_ascii_case(candidate))
                    .cloned()
            })
        })
        .ok_or_else(|| anyhow::anyhow!("voice has no English phoneme for {phone:?} in {word:?}"))
}

fn english_phones(lyric: &str, set: &PhoneSet) -> Result<Vec<String>> {
    let lyric = lyric.trim();
    if lyric.starts_with('.') || lyric.starts_with('[') {
        return explicit_phones(lyric, set);
    }
    if let Ok(phones) = explicit_phones(lyric, set) {
        return Ok(phones);
    }
    let mut phones = Vec::new();
    for word in lyric
        .to_ascii_lowercase()
        .split(|character: char| !character.is_ascii_alphabetic() && character != '\'')
        .map(|word| word.trim_matches('\''))
        .filter(|word| !word.is_empty() && *word != "'")
    {
        let pronunciation = freeloid_g2p::english::word_pronunciation(word)?;
        for phone in pronunciation {
            phones.push(english_symbol(set, &phone, word)?);
        }
    }
    if phones.is_empty() {
        bail!("English lyric has no pronounceable words");
    }
    Ok(phones)
}

fn mandarin_pinyin_phones(lyric: &str, set: &PhoneSet) -> Result<Vec<String>> {
    let mut output = Vec::new();
    for raw in lyric.split_whitespace() {
        let clean = raw.trim_matches(['[', ']', ',', '|']);
        let token = clean
            .strip_suffix(['1', '2', '3', '4', '5'])
            .unwrap_or(clean)
            .to_lowercase()
            .replace('ü', "v");
        if token.is_empty() {
            continue;
        }
        if let Some(phone) = symbol(set, &token) {
            output.push(phone);
            continue;
        }
        let initials = [
            "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x",
            "r", "z", "c", "s", "y", "w",
        ];
        let initial = initials
            .iter()
            .find(|initial| token.starts_with(**initial))
            .copied();
        let mut final_part = initial.map_or(token.as_str(), |initial| &token[initial.len()..]);
        if final_part.is_empty() {
            bail!("incomplete Mandarin pinyin syllable {raw:?}");
        }
        if initial.is_some_and(|initial| matches!(initial, "j" | "q" | "x" | "y"))
            && let Some(rest) = final_part.strip_prefix('u')
        {
            final_part = match rest {
                "" => "v",
                "e" => "ve",
                "an" => "van",
                "n" => "vn",
                _ => {
                    return Err(anyhow::anyhow!(
                        "unsupported Mandarin pinyin syllable {raw:?}"
                    ));
                }
            };
        }
        final_part = match final_part {
            "iu" => "iou",
            "ui" => "uei",
            "un" => "uen",
            other => other,
        };
        if let Some(initial) = initial {
            output.push(
                symbol(set, initial)
                    .ok_or_else(|| anyhow::anyhow!("voice has no Mandarin initial {initial:?}"))?,
            );
        }
        output.push(symbol(set, final_part).ok_or_else(|| {
            anyhow::anyhow!("voice has no Mandarin final {final_part:?} for {raw:?}")
        })?);
    }
    if output.is_empty() {
        bail!("Mandarin pinyin input is empty");
    }
    Ok(output)
}

pub fn resolve_phones(lyric: &str, language: &str, set: &PhoneSet) -> Result<Vec<String>> {
    let lyric = lyric.trim();
    if lyric.starts_with('.') || lyric.starts_with('[') {
        return explicit_phones(lyric, set);
    }
    if lyric.eq_ignore_ascii_case("br") {
        for pause in PAUSE_LYRICS {
            if set.index(pause).is_ok() {
                return Ok(vec![(*pause).to_owned()]);
            }
        }
        bail!("voice has no pause phoneme for {lyric:?} in {}", set.name);
    }
    let language = language.to_ascii_lowercase();
    let languages: Vec<_> = language
        .split(|character: char| !character.is_ascii_alphanumeric())
        .collect();
    if languages.contains(&"japanese") {
        japanese_phones(lyric, set)
    } else if languages.contains(&"english") {
        english_phones(lyric, set)
    } else if languages.contains(&"mandarin") || languages.contains(&"chinese") {
        mandarin_pinyin_phones(lyric, set)
    } else {
        explicit_phones(lyric, set)
    }
}

const PAUSE_LYRICS: &[&str] = &["br", "sil", "pau", "cl"];

/// Returns whether a score lyric asks SynthV to sustain the preceding phone.
pub fn is_continuation_lyric(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('+') || matches!(text, "-" | "–" | "—" | "－" | "ー" | "~" | "～")
}

/// Language-neutral markers (pauses, breath and continuations) carry no script
/// or pronunciation clues and must not decide a phrase's spoken language.
pub fn is_language_neutral_lyric(text: &str) -> bool {
    let text = text.trim();
    is_continuation_lyric(text)
        || PAUSE_LYRICS
            .iter()
            .any(|marker| text.eq_ignore_ascii_case(marker))
}

/// A bare `+` starts a new pitch segment on the sustained phone. The `+~`
/// extender marker keeps the previous phone's natural-pitch segment instead.
pub fn continuation_has_natural_pitch_onset(text: &str) -> bool {
    text.trim() == "+"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> PhoneSet {
        let symbols: Vec<String> = [
            "a", "i", "u", "e", "o", "N", "cl", "f", "sh", "ch", "j", "t", "d", "ts", "w", "v",
            "k", "ky", "gy", "by", "py", "hy", "r", "s", "z", "h", "b", "p", "m", "n", "y", "g",
            "kw", "gw", "ty", "dy", "ny", "my", "ry",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        PhoneSet {
            name: "japanese".into(),
            categories: vec![String::new(); symbols.len()],
            unified: symbols.clone(),
            symbols,
            classes: Vec::new(),
        }
    }

    #[test]
    fn continuation_lyric_markers_keep_existing_synthv_behavior() {
        for marker in ["+", "+~", "+a", "-", "–", "—", "－", "ー", "~", "～"] {
            assert!(is_continuation_lyric(marker), "{marker:?}");
        }
        for lyric in ["", "a", "a+"] {
            assert!(!is_continuation_lyric(lyric), "{lyric:?}");
        }
        assert!(is_continuation_lyric("  +  "));
        assert!(continuation_has_natural_pitch_onset(" + "));
        assert!(!continuation_has_natural_pitch_onset("+~"));
        assert!(!continuation_has_natural_pitch_onset("+a"));
    }

    #[test]
    fn resolves_kana_using_clf_tables_and_small_kana_rules() {
        let set = set();
        for (lyric, expected) in [
            ("ふぁ", ["f", "a"].as_slice()),
            ("ファ", ["f", "a"].as_slice()),
            ("ふぃ", ["f", "i"].as_slice()),
            ("ふぇ", ["f", "e"].as_slice()),
            ("ふぉ", ["f", "o"].as_slice()),
            ("どん", ["d", "o", "N"].as_slice()),
            ("ドン", ["d", "o", "N"].as_slice()),
            ("きゃ", ["ky", "a"].as_slice()),
            ("しょ", ["sh", "o"].as_slice()),
            ("いぇ", ["y", "e"].as_slice()),
            ("イェ", ["y", "e"].as_slice()),
        ] {
            assert_eq!(japanese_phones(lyric, &set).unwrap(), expected, "{lyric}");
        }
    }
    #[test]
    fn clipped_japanese_consonant_is_explicit_compatibility_fallback() {
        assert_eq!(clipped_japanese_consonant("ky"), Some("ky"));
        assert_eq!(clipped_japanese_consonant("k"), Some("k"));
        assert_eq!(clipped_japanese_consonant("st"), None);
    }
}
