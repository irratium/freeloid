//! Built-in localization without third-party crates.
//!
//! English is the source language and lives directly in the code as the
//! fallback text passed to `tr!` / `trn!`. Other languages are stored in
//! `locales/<code>.lang` and embedded into the binary at compile time.
//!
//! Locale file format:
//! ```text
//! # comment
//! menu.file = Файл
//! status.exported = WAV экспортирован в {path}
//! voices.count.one = {count} голос
//! voices.count.few = {count} голоса
//! voices.count.many = {count} голосов
//! voices.count.other = {count} голоса
//! ```

use crate::app_assets;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Language {
    English,
    Russian,
    ChineseSimplified,
    Japanese,
}

impl Language {
    pub const ALL: [Language; 4] = [
        Language::English,
        Language::Russian,
        Language::ChineseSimplified,
        Language::Japanese,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Russian => "ru",
            Language::ChineseSimplified => "zh-CN",
            Language::Japanese => "ja",
        }
    }

    pub fn native_name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Russian => "Русский",
            Language::ChineseSimplified => "简体中文",
            Language::Japanese => "日本語",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        let code = code
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .replace('_', "-")
            .to_ascii_lowercase();
        if code == "en" || code.starts_with("en-") {
            return Some(Language::English);
        }
        if code == "ru" || code.starts_with("ru-") {
            return Some(Language::Russian);
        }
        if code == "ja" || code.starts_with("ja-") {
            return Some(Language::Japanese);
        }
        if code == "zh"
            || code.starts_with("zh-cn")
            || code.starts_with("zh-sg")
            || code.starts_with("zh-hans")
            || code == "zh-hans"
        {
            return Some(Language::ChineseSimplified);
        }
        None
    }

    const fn index(self) -> u8 {
        match self {
            Language::English => 0,
            Language::Russian => 1,
            Language::ChineseSimplified => 2,
            Language::Japanese => 3,
        }
    }

    fn from_index(index: u8) -> Self {
        match index {
            1 => Language::Russian,
            2 => Language::ChineseSimplified,
            3 => Language::Japanese,
            _ => Language::English,
        }
    }

    fn plural_category(self, count: usize) -> &'static str {
        match self {
            Language::English => {
                if count == 1 {
                    "one"
                } else {
                    "other"
                }
            }
            Language::Russian => {
                let last_two = count % 100;
                let last = count % 10;
                if last == 1 && last_two != 11 {
                    "one"
                } else if (2..=4).contains(&last) && !(12..=14).contains(&last_two) {
                    "few"
                } else {
                    "many"
                }
            }
            Language::ChineseSimplified | Language::Japanese => "other",
        }
    }
}

struct Catalog {
    entries: HashMap<String, String>,
}

static CURRENT: AtomicU8 = AtomicU8::new(Language::English.index() as u8);
static CATALOGS: OnceLock<HashMap<Language, Catalog>> = OnceLock::new();

pub fn init() {
    let saved = std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|text| Language::from_code(&text));
    let language = saved.unwrap_or_else(detect_system_language);
    CURRENT.store(language.index(), Ordering::Relaxed);
}

pub fn current() -> Language {
    Language::from_index(CURRENT.load(Ordering::Relaxed))
}

pub fn set_language(language: Language) {
    CURRENT.store(language.index(), Ordering::Relaxed);
    let path = settings_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format!("{}\n", language.code()));
}

fn settings_path() -> PathBuf {
    app_assets::freeloid_data_dir().join("language.txt")
}

fn detect_system_language() -> Language {
    for variable in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(variable)
            && let Some(language) = Language::from_code(&value)
        {
            return language;
        }
    }
    Language::English
}

fn catalogs() -> &'static HashMap<Language, Catalog> {
    CATALOGS.get_or_init(|| {
        let mut catalogs = HashMap::new();
        for (language, embedded) in [
            (Language::Russian, include_str!("../locales/ru.lang")),
            (
                Language::ChineseSimplified,
                include_str!("../locales/zh-CN.lang"),
            ),
            (Language::Japanese, include_str!("../locales/ja.lang")),
        ] {
            let text = std::fs::read_to_string(
                app_assets::freeloid_data_dir()
                    .join("locales")
                    .join(format!("{}.lang", language.code())),
            )
            .unwrap_or_else(|_| embedded.to_owned());
            catalogs.insert(
                language,
                Catalog {
                    entries: parse_locale(&text),
                },
            );
        }
        catalogs
    })
}

fn parse_locale(text: &str) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        entries.insert(key.to_owned(), unescape_locale(value.trim()));
    }
    entries
}

fn unescape_locale(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn lookup(language: Language, key: &str) -> Option<&'static str> {
    if language == Language::English {
        return None;
    }
    catalogs()
        .get(&language)
        .and_then(|catalog| catalog.entries.get(key))
        .map(String::as_str)
}

fn render(template: &str, args: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let name = after[..close].trim();
        if let Some((_, value)) = args.iter().find(|(arg, _)| *arg == name) {
            out.push_str(value);
        } else if name.is_empty() {
            out.push_str("{}");
        } else {
            out.push('{');
            out.push_str(&after[..close]);
            out.push('}');
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

pub fn text(key: &str, english: &str) -> String {
    text_args(key, english, &[])
}

pub fn text_args(key: &str, english: &str, args: &[(&str, String)]) -> String {
    let template = lookup(current(), key).unwrap_or(english);
    render(template, args)
}

#[allow(dead_code)]
pub fn plural(key: &str, count: usize, english_one: &str, english_other: &str) -> String {
    plural_args(key, count, english_one, english_other, &[])
}

#[allow(dead_code)]
pub fn plural_args(
    key: &str,
    count: usize,
    english_one: &str,
    english_other: &str,
    extra: &[(&str, String)],
) -> String {
    let language = current();
    let category = language.plural_category(count);
    let category_key = format!("{key}.{category}");
    let fallback_key = format!("{key}.other");
    let template = lookup(language, &category_key)
        .or_else(|| lookup(language, &fallback_key))
        .unwrap_or(if count == 1 {
            english_one
        } else {
            english_other
        });
    let mut args = Vec::with_capacity(extra.len() + 1);
    args.push(("count", count.to_string()));
    args.extend(extra.iter().map(|(name, value)| (*name, value.clone())));
    render(template, &args)
}

/// Find a CJK-capable font for the selected language. Fonts are not bundled:
/// the app checks the user data directory first and then common system paths.
pub fn cjk_font(language: Language) -> Option<(&'static str, Vec<u8>, u32)> {
    let dir = app_assets::freeloid_data_dir().join("fonts");
    let mut candidates: Vec<(PathBuf, u32)> = Vec::new();
    match language {
        Language::ChineseSimplified => {
            candidates.push((dir.join("NotoSansSC-Regular.ttf"), 0));
            candidates.push((dir.join("NotoSansSC-Regular.otf"), 0));
            candidates.push((dir.join("NotoSansCJK-Regular.ttc"), 2));
            candidates.push((
                PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
                2,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                2,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc"),
                2,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc"),
                2,
            ));
            candidates.push((PathBuf::from("C:\\Windows\\Fonts\\msyh.ttc"), 0));
            candidates.push((PathBuf::from("C:\\Windows\\Fonts\\simsun.ttc"), 0));
            candidates.push((PathBuf::from("/System/Library/Fonts/PingFang.ttc"), 0));
            candidates.push((PathBuf::from("/System/Library/Fonts/STHeiti Light.ttc"), 0));
        }
        Language::Japanese => {
            candidates.push((dir.join("NotoSansJP-Regular.ttf"), 0));
            candidates.push((dir.join("NotoSansJP-Regular.otf"), 0));
            candidates.push((dir.join("NotoSansCJK-Regular.ttc"), 0));
            candidates.push((
                PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
                0,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                0,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc"),
                0,
            ));
            candidates.push((
                PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc"),
                0,
            ));
            candidates.push((PathBuf::from("C:\\Windows\\Fonts\\YuGothR.ttc"), 0));
            candidates.push((PathBuf::from("C:\\Windows\\Fonts\\msgothic.ttc"), 0));
            candidates.push((
                PathBuf::from("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"),
                0,
            ));
        }
        _ => return None,
    }
    for (path, index) in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            return Some(("freeloid-cjk", bytes, index));
        }
    }
    None
}

/// Localize a string. English is the fallback baked into the code, the key is
/// looked up in the active language catalog.
#[macro_export]
macro_rules! tr {
    ($key:literal, $english:literal $(,)?) => {
        $crate::i18n::text($key, $english)
    };
    ($key:literal, $english:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        $crate::i18n::text_args(
            $key,
            $english,
            &[$( (stringify!($name), ($value).to_string()) ),+],
        )
    }};
}

/// Localize a pluralized string. The locale file provides `key.one`,
/// `key.few`, `key.many` and/or `key.other` entries; `{count}` is always
/// available as a placeholder.
#[macro_export]
macro_rules! trn {
    ($key:literal, $count:expr, $one:literal, $other:literal $(,)?) => {
        $crate::i18n::plural($key, $count as usize, $one, $other)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_and_values() {
        let entries =
            parse_locale("# comment\n\nmenu.file = Файл\nstatus.exported = Готово: {path}\n");
        assert_eq!(entries.get("menu.file").map(String::as_str), Some("Файл"));
        assert_eq!(
            entries.get("status.exported").map(String::as_str),
            Some("Готово: {path}")
        );
    }

    #[test]
    fn renders_named_placeholders() {
        let rendered = render("WAV exported to {path}", &[("path", "song.wav".to_owned())]);
        assert_eq!(rendered, "WAV exported to song.wav");
        assert_eq!(render("plain", &[]), "plain");
        assert_eq!(render("keep {missing}", &[]), "keep {missing}");
    }

    #[test]
    fn russian_plural_categories() {
        let expected = [
            (0, "many"),
            (1, "one"),
            (2, "few"),
            (4, "few"),
            (5, "many"),
            (11, "many"),
            (12, "many"),
            (14, "many"),
            (21, "one"),
            (22, "few"),
            (25, "many"),
            (101, "one"),
            (111, "many"),
        ];
        for (count, category) in expected {
            assert_eq!(Language::Russian.plural_category(count), category);
        }
        assert_eq!(Language::English.plural_category(1), "one");
        assert_eq!(Language::English.plural_category(2), "other");
        assert_eq!(Language::Japanese.plural_category(1), "other");
        assert_eq!(Language::ChineseSimplified.plural_category(1), "other");
    }

    #[test]
    fn embedded_locales_are_valid() {
        let planes = [
            ("ru", include_str!("../locales/ru.lang")),
            ("zh-CN", include_str!("../locales/zh-CN.lang")),
            ("ja", include_str!("../locales/ja.lang")),
        ];
        for (code, content) in planes {
            let entries = parse_locale(content);
            assert!(!entries.is_empty(), "locale {code} has no entries");
            assert!(
                entries
                    .iter()
                    .all(|(key, value)| !key.is_empty() && !value.is_empty()),
                "locale {code} has an empty key or value"
            );
        }
    }

    #[test]
    fn locale_escapes_newlines() {
        assert_eq!(unescape_locale("a\\nb"), "a\nb");
        assert_eq!(unescape_locale("tab\\there"), "tab\there");
        assert_eq!(unescape_locale("plain"), "plain");
    }

    #[test]
    fn all_source_keys_exist_in_every_locale() {
        let tr_needle = format!("tr{}", "!(");
        let trn_needle = format!("trn{}", "!(");
        let mut keys = std::collections::BTreeSet::new();
        let mut pending = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).expect("src directory is readable") {
                    pending.push(entry.expect("src entry is readable").path());
                }
                continue;
            }
            if path.extension().and_then(|value| value.to_str()) != Some("rs") {
                continue;
            }
            let content = std::fs::read_to_string(&path).expect("source file is readable");
            for needle in [&tr_needle, &trn_needle] {
                let mut rest = content.as_str();
                while let Some(position) = rest.find(needle.as_str()) {
                    let before = rest[..position].chars().last();
                    if before.is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_')) {
                        let after = rest[position + needle.len()..].trim_start();
                        if let Some(after) = after.strip_prefix('"')
                            && let Some(end) = after.find('"')
                        {
                            keys.insert(after[..end].to_owned());
                        }
                    }
                    rest = &rest[position + needle.len()..];
                }
            }
        }
        assert!(!keys.is_empty(), "no localization keys found in src");
        let planes = [
            include_str!("../locales/ru.lang"),
            include_str!("../locales/zh-CN.lang"),
            include_str!("../locales/ja.lang"),
        ];
        for content in planes {
            let entries = parse_locale(content);
            let missing = keys
                .iter()
                .filter(|key| {
                    !entries.contains_key(*key)
                        && !entries.contains_key(&format!("{key}.other"))
                })
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                missing.is_empty(),
                "locale is missing keys: {}",
                missing.join(", ")
            );
        }
    }

    #[test]
    fn language_codes_round_trip() {
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
        assert_eq!(Language::from_code("ru_RU.UTF-8"), Some(Language::Russian));
        assert_eq!(Language::from_code("ja_JP.UTF-8"), Some(Language::Japanese));
        assert_eq!(
            Language::from_code("zh_CN.UTF-8"),
            Some(Language::ChineseSimplified)
        );
        assert_eq!(Language::from_code("zh-TW"), None);
    }
}
