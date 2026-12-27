//! Shared lyric language auto-detection used by SynthV and VOCALOID6.

/// One lyric clue considered by language detection.
#[derive(Clone, Debug)]
pub struct LyricClue<'a> {
    pub lyric: &'a str,
    pub phoneme: Option<&'a str>,
    /// True when explicit note overrides force a different language/phoneme set.
    pub disabled: bool,
}

/// Detects the phrase language using the shared script/pronunciation rules.
///
/// `candidates` holds candidate language names as exposed by the engine
/// (`japanese`, `english`, `mandarin`, ...). `resolve` reports whether `lyric`
/// can be pronounced in that language, and `is_neutral` filters pause,
/// breath and continuation markers that carry no language clue.
pub fn detect_language<'a>(
    clues: &[LyricClue<'_>],
    candidates: &[&'a str],
    phonemizer: Option<&str>,
    is_neutral: impl Fn(&str) -> bool,
    resolve: impl Fn(&str, &str) -> bool,
) -> Option<&'a str> {
    let lyrics = clues
        .iter()
        .filter(|note| !note.disabled)
        .flat_map(|note| {
            [
                note.lyric.trim(),
                note.phoneme.unwrap_or("").trim(),
            ]
        })
        .filter(|lyric| !lyric.is_empty() && !is_neutral(lyric))
        .collect::<Vec<_>>();
    let contains = |needle: &str| {
        candidates
            .iter()
            .find(|candidate| candidate.to_ascii_lowercase().contains(needle))
            .copied()
    };
    let has = |predicate: fn(char) -> bool| lyrics.iter().any(|lyric| lyric.chars().any(predicate));

    let japanese_script_count = lyrics
        .iter()
        .filter(|lyric| {
            lyric
                .chars()
                .any(|character| matches!(character as u32, 0x3040..=0x30ff))
        })
        .count();
    let latin_lyric_count = lyrics
        .iter()
        .filter(|lyric| {
            lyric
                .chars()
                .any(|character| character.is_ascii_alphabetic())
        })
        .count();
    if japanese_script_count > 0
        && (latin_lyric_count == 0 || japanese_script_count >= latin_lyric_count)
    {
        return contains("japanese");
    }
    if has(|character| matches!(character as u32, 0xac00..=0xd7af)) {
        return contains("korean");
    }
    if has(|character| matches!(character as u32, 0x3400..=0x9fff)) {
        return contains("japanese")
            .or_else(|| contains("mandarin"))
            .or_else(|| contains("chinese"));
    }
    if has(|character| matches!(character, 'ñ' | 'Ñ' | '¿' | '¡')) {
        return contains("spanish");
    }
    if has(|character| matches!(character, 'ā' | 'á' | 'ǎ' | 'à' | 'ē' | 'ě' | 'ǒ' | 'ǚ'))
        && let Some(language) = contains("mandarin").or_else(|| contains("chinese"))
    {
        return Some(language);
    }
    let tone_numbered_pinyin = lyrics
        .iter()
        .filter(|lyric| {
            lyric.split_whitespace().next().is_some()
                && lyric.split_whitespace().all(|token| {
                    let bytes = token.as_bytes();
                    bytes.len() >= 2
                        && bytes.last().is_some_and(|byte| matches!(byte, b'1'..=b'5'))
                        && token[..token.len() - 1]
                            .chars()
                            .all(|character| character.is_ascii_alphabetic())
                })
        })
        .count();
    if tone_numbered_pinyin >= 2
        && tone_numbered_pinyin * 2 >= lyrics.len()
        && let Some(language) = contains("mandarin").or_else(|| contains("chinese"))
    {
        return Some(language);
    }
    if has(|character| matches!(character, 'á' | 'é' | 'í' | 'ó' | 'ú' | 'ü')) {
        return contains("spanish");
    }
    let all_japanese_romaji =
        !lyrics.is_empty() && lyrics.iter().all(|lyric| looks_like_japanese_romaji(lyric));
    let japanese = contains("japanese");
    let has_cjk = has(|character| matches!(character as u32, 0x3040..=0x30ff | 0x3400..=0x9fff));
    if !has_cjk && let Some(language) = phonemizer_language_hint(phonemizer) {
        if language == "english"
            && let Some(english) = contains("english")
        {
            return Some(english);
        }
        if language == "japanese" && all_japanese_romaji {
            if let Some(japanese) = japanese {
                return Some(japanese);
            }
        }
        if let Some(set) = contains(language) {
            return Some(set);
        }
    }
    if all_japanese_romaji && let Some(japanese) = japanese {
        if lyrics
            .iter()
            .all(|lyric| resolve(lyric, japanese))
        {
            return Some(japanese);
        }
    }
    if !lyrics.is_empty() {
        let mut best: Option<(&str, usize)> = None;
        for candidate in candidates {
            if !all_japanese_romaji && Some(*candidate) == japanese {
                continue;
            }
            let resolvable = lyrics
                .iter()
                .filter(|lyric| resolve(lyric, candidate))
                .count();
            if resolvable > 0 && best.is_none_or(|(_, count)| resolvable > count) {
                best = Some((*candidate, resolvable));
            }
        }
        if let Some((language, _)) = best {
            return Some(language);
        }
    }
    if all_japanese_romaji {
        return japanese;
    }
    if lyrics.is_empty() {
        return candidates.first().copied();
    }
    contains("english")
        .or_else(|| {
            japanese.and_then(|japanese| {
                candidates
                    .iter()
                    .find(|candidate| **candidate != japanese)
                    .copied()
            })
        })
        .or_else(|| candidates.first().copied())
}

fn phonemizer_language_hint(phonemizer: Option<&str>) -> Option<&'static str> {
    let id = phonemizer?.trim().to_ascii_lowercase();
    if id.is_empty() {
        return None;
    }
    const HINTS: &[(&str, &str)] = &[
        ("english", "english"),
        ("enxsampa", "english"),
        ("en_xsampa", "english"),
        ("en-x-sampa", "english"),
        ("xsampa", "english"),
        ("japanese", "japanese"),
        ("mandarin", "mandarin"),
        ("chinese", "mandarin"),
        ("pinyin", "mandarin"),
        ("spanish", "spanish"),
        ("korean", "korean"),
    ];
    HINTS
        .iter()
        .find_map(|(needle, language)| id.contains(needle).then_some(*language))
}

/// Returns whether text is composed of Japanese romaji morae.
pub fn looks_like_japanese_romaji(text: &str) -> bool {
    const MORA: &[&str] = &[
        "a", "i", "u", "e", "o", "ka", "ki", "ku", "ke", "ko", "kya", "kyu", "kyo", "ga", "gi",
        "gu", "ge", "go", "gya", "gyu", "gyo", "sa", "si", "shi", "su", "se", "so", "sha", "shu",
        "sho", "sya", "syu", "syo", "za", "zi", "ji", "zu", "ze", "zo", "ja", "ju", "jo", "zya",
        "zyu", "zyo", "ta", "ti", "chi", "tu", "tsu", "te", "to", "cha", "chu", "cho", "tya",
        "tyu", "tyo", "da", "di", "du", "de", "do", "na", "ni", "nu", "ne", "no", "nya", "nyu",
        "nyo", "ha", "hi", "fu", "hu", "he", "ho", "hya", "hyu", "hyo", "ba", "bi", "bu", "be",
        "bo", "bya", "byu", "byo", "pa", "pi", "pu", "pe", "po", "pya", "pyu", "pyo", "ma", "mi",
        "mu", "me", "mo", "mya", "myu", "myo", "ya", "yu", "yo", "ra", "ri", "ru", "re", "ro",
        "rya", "ryu", "ryo", "wa", "wi", "we", "wo", "va", "vi", "vu", "ve", "vo",
    ];
    let normalized = text.trim().to_ascii_lowercase().replace('\'', "");
    if normalized.is_empty()
        || !normalized
            .chars()
            .all(|character| character.is_ascii_alphabetic() || character.is_ascii_whitespace())
    {
        return false;
    }
    normalized.split_whitespace().all(|word| {
        let bytes = word.as_bytes();
        let mut reachable = vec![false; bytes.len() + 1];
        reachable[0] = true;
        for index in 0..bytes.len() {
            if !reachable[index] {
                continue;
            }
            for mora in MORA {
                let end = index + mora.len();
                if end <= bytes.len() && &word[index..end] == *mora {
                    reachable[end] = true;
                }
            }
            if bytes[index] == b'n'
                && (index + 1 == bytes.len()
                    || (!matches!(bytes[index + 1], b'a' | b'i' | b'u' | b'e' | b'o' | b'y')
                        && bytes[index + 1].is_ascii_alphabetic()))
            {
                reachable[index + 1] = true;
            }
            if index + 1 < bytes.len()
                && bytes[index] == bytes[index + 1]
                && !matches!(bytes[index], b'a' | b'i' | b'u' | b'e' | b'o' | b'n')
            {
                reachable[index + 1] = true;
            }
        }
        reachable[bytes.len()]
    })
}
