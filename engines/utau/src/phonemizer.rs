use crate::{VoiceSample, Voicebank};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phonemizer {
    #[default]
    Default,
    JapaneseVcv,
    JapaneseCvvc,
    JapanesePresamp,
}

impl Phonemizer {
    pub const ALL: [Self; 4] = [
        Self::Default,
        Self::JapaneseVcv,
        Self::JapaneseCvvc,
        Self::JapanesePresamp,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Default => "OpenUtau.Core.DefaultPhonemizer",
            Self::JapaneseVcv => "OpenUtau.Plugin.Builtin.JapaneseVCVPhonemizer",
            Self::JapaneseCvvc => "OpenUtau.Plugin.Builtin.JapaneseCVVCPhonemizer",
            Self::JapanesePresamp => "OpenUtau.Plugin.Builtin.JapanesePresampPhonemizer",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "Default Phonemizer",
            Self::JapaneseVcv => "Japanese VCV Phonemizer (legacy)",
            Self::JapaneseCvvc => "Japanese CVVC Phonemizer (legacy)",
            Self::JapanesePresamp => "Japanese Presamp Phonemizer",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.id() == id.split(',').next().unwrap_or(id).trim())
    }

    pub fn process(
        self,
        note: PhonemeNote<'_>,
        previous: Option<&str>,
        bank: Option<&Voicebank>,
    ) -> String {
        let (mut lyric, hint) = split_lyric(note.lyric);
        let tone = note.tone.saturating_add(note.tone_shift);
        let mapped = |text: &str| {
            let bank = bank?;
            note.alternate
                .and_then(|alt| bank.mapped_oto(&format!("{text}{alt}"), tone, note.color))
                .or_else(|| bank.mapped_oto(text, tone, note.color))
        };
        if self == Self::Default {
            let kana = crate::romaji_alias(&lyric);
            let found = mapped(&lyric)
                .or_else(|| kana.as_deref().and_then(|kana| mapped(kana)))
                .or_else(|| mapped(&format!("- {lyric}")))
                .or_else(|| {
                    kana.as_deref()
                        .and_then(|kana| mapped(&format!("- {kana}")))
                });
            return found.map_or(lyric, |oto| oto.alias.clone());
        }
        if self == Self::JapanesePresamp {
            return process_presamp(note, &lyric, hint.as_deref(), previous, bank);
        }
        if self == Self::JapaneseVcv {
            lyric = crate::romaji_alias(&lyric).unwrap_or(lyric);
        }
        let lyric = normalize_kana(&lyric);
        if let Some(hint) = hint.filter(|text| !text.is_empty())
            && let Some(oto) = mapped(&normalize_kana(&hint))
        {
            return oto.alias.clone();
        }
        let vowel = previous.and_then(|text| {
            let (lyric, hint) = split_lyric(text);
            let text = hint.as_deref().filter(|s| !s.is_empty()).unwrap_or(&lyric);
            let text = if self == Self::JapaneseVcv {
                crate::romaji_alias(text).unwrap_or_else(|| text.to_owned())
            } else {
                text.to_owned()
            };
            let text = normalize_kana(&text);
            tail_vowel(text.chars().last()?)
        });
        let tests = if let Some(vowel) = vowel {
            vec![
                format!("{vowel} {lyric}"),
                format!("* {lyric}"),
                lyric.clone(),
                format!("- {lyric}"),
            ]
        } else {
            vec![format!("- {lyric}"), lyric.clone()]
        };
        let candidates: Vec<_> = tests.iter().filter_map(|text| mapped(text)).collect();
        candidates
            .iter()
            .find(|oto| bank.is_some_and(|bank| bank.is_color_match(&oto.alias, note.color)))
            .or_else(|| candidates.first())
            .map_or(lyric, |oto| oto.alias.clone())
    }

    pub fn process_output(
        self,
        note: PhonemeNote<'_>,
        previous: Option<&str>,
        bank: Option<&Voicebank>,
    ) -> Vec<GeneratedPhoneme> {
        vec![GeneratedPhoneme::new(
            0,
            self.process(note, previous, bank),
            0,
        )]
    }
}

pub struct PresampContext<'a> {
    pub note: PhonemeNote<'a>,
    pub vc: PhonemeAttributes<'a>,
    pub pre_c: PhonemeAttributes<'a>,
    pub previous: Option<&'a str>,
    pub next: Option<(PhonemeNote<'a>, f64)>,
    pub duration: i32,
    pub leading_limit: Option<i32>,
    pub velocity: f64,
}

pub fn process_japanese_presamp_output(
    context: PresampContext<'_>,
    ms_to_ticks: impl Fn(f64) -> i32,
    ms_duration: impl Fn(i32) -> f64,
    bank: Option<&Voicebank>,
) -> Vec<GeneratedPhoneme> {
    let PresampContext {
        note,
        vc,
        pre_c,
        previous,
        next,
        duration,
        leading_limit,
        velocity,
    } = context;
    let config = bank
        .map(Voicebank::current_presamp)
        .unwrap_or_else(|| std::sync::Arc::new(crate::PresampConfig::default()));
    let (_, hint) = split_lyric(note.lyric);
    let (head, initial_consonant, simple) = presamp_head(
        note,
        previous,
        next.map(|(note, _)| note.lyric),
        bank,
        &config,
    );
    let mut result = vec![GeneratedPhoneme::new(0, head, 0)];
    let Some(bank) = bank else {
        return result;
    };
    if simple || duration <= 0 {
        return result;
    }
    let config = config.as_ref();
    let lyric_source = presamp_lyric(config, note.lyric);
    let current = presamp_alias(config, &lyric_source);
    let (current_vowel, current_consonant, _) = presamp_symbols(config, &current);
    if initial_consonant && hint.as_deref().unwrap_or("").is_empty() {
        if let Some(consonant) = current_consonant
            && !config
                .priorities
                .iter()
                .any(|priority| priority == consonant)
            && !result[0].phoneme.contains(&config.vcv_pad)
        {
            let alias = format!("-{}{consonant}", config.vcv_pad);
            let pre_note = PhonemeNote {
                tone_shift: pre_c.tone_shift,
                color: pre_c.color,
                alternate: pre_c.alternate,
                ..note
            };
            if let (Some(oto), Some(main_oto)) = (
                presamp_oto(bank, pre_note, &[alias], true),
                presamp_oto(bank, note, &[result[0].phoneme.clone()], false),
            ) {
                let mut length = (f64::from(ms_to_ticks(-main_oto.preutter_ms).saturating_neg())
                    * 2f64.powf(1.0 - velocity / 100.0))
                .max(30.0);
                if let Some(limit) = leading_limit {
                    length = length.min(f64::from(limit));
                }
                let mut phone =
                    GeneratedPhoneme::new(2, oto.alias.clone(), (-length).round_ties_even() as i32);
                presamp_color(&mut phone, bank, pre_c.color);
                if config.consonant_flags == "p0" {
                    phone.expressions.push(PhonemeExpression {
                        abbr: "norm".into(),
                        value: 0.0,
                    });
                }
                result.insert(0, phone);
            }
        }
    }
    let Some((next_note, next_velocity)) = next else {
        return result;
    };
    let (_, next_hint) = split_lyric(next_note.lyric);
    let Some(vowel) = current_vowel else {
        return result;
    };
    if next_hint.as_deref().is_some_and(|hint| !hint.is_empty()) {
        return result;
    }
    if !config.must_vc && ms_duration(duration) < 100.0 {
        return result;
    }
    let next_source = presamp_lyric(config, next_note.lyric);
    let next_base = presamp_alias(config, &next_source);
    if presamp_vowel_prefix(&next_source, &config.vcv_pad)
        || presamp_vowel_prefix(&next_source, &config.vc_pad)
    {
        return result;
    }
    let mut tests;
    if next_source.contains('・') {
        if next_source == "・" {
            return result;
        }
        let vowel_upper = next_source
            .chars()
            .find(|ch| "あいうえおんン".contains(*ch))
            .map(|ch| ch.to_string())
            .unwrap_or_default();
        let mut next_tests = vec![
            format!("{vowel}{}{next_source}", config.vcv_pad),
            format!("{vowel}{}{vowel_upper}・", config.vcv_pad),
            format!("{vowel}{}・{vowel_upper}", config.vcv_pad),
        ];
        next_tests.extend(presamp_glottal_cv(
            config,
            &next_source,
            &format!("-{}{lyric_source}", config.vcv_pad),
        ));
        if presamp_oto(bank, next_note, &next_tests, false)
            .is_some_and(|oto| oto.alias.contains(&format!("{vowel}{}", config.vcv_pad)))
        {
            return result;
        }
        tests = vec![format!("{vowel}{}・", config.vc_pad)];
    } else {
        let (_, Some(consonant), priority) = presamp_symbols(config, &next_base) else {
            return result;
        };
        if !priority {
            let next_tests = vec![
                format!("{vowel}{}{next_base}", config.vcv_pad),
                format!("{vowel}{}{next_base}", config.vc_pad),
                next_base.clone(),
            ];
            if presamp_oto(bank, next_note, &next_tests, false).is_some_and(|oto| {
                presamp_vowel_prefix(&oto.alias, &config.vcv_pad)
                    || presamp_vowel_prefix(&oto.alias, &config.vc_pad)
            }) {
                return result;
            }
        }
        tests = vec![format!("{vowel}{}{consonant}", config.vc_pad)];
        let substitute = match consonant {
            "ty" | "ch" | "ts" => Some("t"),
            "j" | "dy" => Some("d"),
            "gy" => Some("g"),
            "ky" => Some("k"),
            "py" => Some("p"),
            "ny" => Some("n"),
            "ry" => Some("r"),
            "my" => Some("m"),
            "hy" | "f" => Some("h"),
            "by" | "v" => Some("b"),
            "dz" => Some("z"),
            "l" => Some("r"),
            "ly" => Some("l"),
            _ => None,
        };
        if let Some(substitute) = substitute {
            tests.push(format!("{vowel}{}{substitute}", config.vc_pad));
        }
    }
    let vc_note = PhonemeNote {
        tone_shift: vc.tone_shift,
        alternate: vc.alternate,
        color: vc.color,
        ..note
    };
    let selected = presamp_oto(bank, vc_note, &tests, true);
    if let Some(oto) = selected {
        let vc_length = bank
            .mapped_oto(
                &next_source,
                next_note.tone.saturating_add(next_note.tone_shift),
                next_note.color,
            )
            .map(|next_oto| {
                let ms = if next_oto.overlap_ms < 0.0 {
                    next_oto.preutter_ms - next_oto.overlap_ms
                } else {
                    next_oto.preutter_ms
                };
                ms_to_ticks(-ms).saturating_neg()
            })
            .unwrap_or(120);
        let vc_length = (f64::from(vc_length) * 2f64.powf(1.0 - next_velocity / 100.0))
            .max(30.0)
            .min(f64::from(duration / 2))
            .round_ties_even() as i32;
        let mut phone =
            GeneratedPhoneme::new(1, oto.alias.clone(), duration.saturating_sub(vc_length));
        presamp_color(&mut phone, bank, vc.color);
        result.push(phone);
    }
    result
}

fn parse_presamp_suffix(source: &str, config: &crate::PresampConfig) -> (String, String) {
    let source = [&config.vc_pad, &config.vcv_pad]
        .into_iter()
        .filter(|pad| !pad.is_empty())
        .find_map(|pad| {
            source
                .contains(pad)
                .then(|| source.split(pad).nth(1).unwrap_or(""))
        })
        .unwrap_or(source);
    let Some(first_char_end) = source.char_indices().nth(1).map(|(index, _)| index) else {
        return (source.to_owned(), String::new());
    };
    let (first, phoneme) = source.split_at(first_char_end);
    let mut phoneme = phoneme.to_owned();
    let mut suffix = String::new();
    for tokens in [&config.nums, &config.appends, &config.pitches] {
        for token in tokens.iter().filter(|token| !token.is_empty()) {
            if let Some(index) = phoneme.find(token) {
                suffix = format!("{}{suffix}", &phoneme[index..]);
                phoneme.truncate(index);
            }
        }
    }
    if let Some(index) = phoneme.find('_') {
        suffix = format!("{}{suffix}", &phoneme[index..]);
        phoneme.truncate(index);
    }
    (format!("{first}{phoneme}"), suffix)
}

fn presamp_lyric(config: &crate::PresampConfig, text: &str) -> String {
    let (lyric, hint) = split_lyric(text);
    let lyric = normalize_kana(
        hint.as_deref()
            .filter(|hint| !hint.is_empty())
            .unwrap_or(&lyric),
    );
    if hint.as_deref().is_some_and(|hint| !hint.is_empty()) {
        lyric
    } else {
        config.replace_lyric(lyric)
    }
}

fn presamp_alias(config: &crate::PresampConfig, lyric: &str) -> String {
    let (mut alias, _) = parse_presamp_suffix(lyric, config);
    if alias != "・" {
        alias.retain(|ch| ch != '・');
    }
    alias
}

fn presamp_symbols<'a>(
    config: &'a crate::PresampConfig,
    alias: &str,
) -> (Option<&'a str>, Option<&'a str>, bool) {
    let lookup = |alias: &str| {
        let consonant = config
            .consonant_for(alias)
            .map(|item| item.consonant.as_str());
        let vowel = config
            .vowel_for(alias)
            .or_else(|| {
                consonant.and_then(|_| {
                    alias
                        .chars()
                        .last()
                        .and_then(|ch| config.vowel_for(&ch.to_string()))
                })
            })
            .map(|item| item.lower.as_str());
        (
            vowel,
            consonant,
            config.priorities.iter().any(|item| item == alias),
        )
    };
    let symbols = lookup(alias);
    if symbols.0.is_some() || symbols.1.is_some() {
        return symbols;
    }
    alias
        .char_indices()
        .rev()
        .find(|(index, ch)| *index > 0 && "ぁぃぅぇぉゃゅょ".contains(*ch))
        .map(|(_, ch)| lookup(&ch.to_string()))
        .unwrap_or(symbols)
}

fn presamp_oto<'a>(
    bank: &'a Voicebank,
    note: PhonemeNote<'_>,
    tests: &[String],
    optional: bool,
) -> Option<&'a crate::OtoSample> {
    let candidates = tests
        .iter()
        .filter_map(|candidate| {
            let tone = note.tone.saturating_add(note.tone_shift);
            note.alternate
                .and_then(|alt| bank.mapped_oto(&format!("{candidate}{alt}"), tone, note.color))
                .or_else(|| bank.mapped_oto(candidate, tone, note.color))
        })
        .collect::<Vec<_>>();
    candidates
        .iter()
        .copied()
        .find(|oto| bank.is_color_match(&oto.alias, note.color))
        .or_else(|| (!optional).then(|| candidates.first().copied()).flatten())
}

fn presamp_vowel_prefix(lyric: &str, pad: &str) -> bool {
    lyric.char_indices().any(|(index, ch)| {
        "aiueonN".contains(ch) && lyric[index + ch.len_utf8()..].starts_with(pad)
    })
}

fn presamp_color(phone: &mut GeneratedPhoneme, bank: &Voicebank, color: &str) {
    if let Some(index) = bank
        .info
        .voice_colors
        .iter()
        .position(|candidate| candidate == color)
    {
        phone.expressions.push(PhonemeExpression {
            abbr: "clr".into(),
            value: index as f32,
        });
    }
}

fn process_presamp(
    note: PhonemeNote<'_>,
    _lyric: &str,
    _hint: Option<&str>,
    previous: Option<&str>,
    bank: Option<&Voicebank>,
) -> String {
    let config = bank
        .map(Voicebank::current_presamp)
        .unwrap_or_else(|| std::sync::Arc::new(crate::PresampConfig::default()));
    presamp_head(note, previous, None, bank, &config).0
}

fn presamp_glottal_cv(config: &crate::PresampConfig, lyric: &str, initial: &str) -> Vec<String> {
    let vowel = lyric
        .chars()
        .find(|ch| "あいうえおんン".contains(*ch))
        .map(|ch| ch.to_string())
        .unwrap_or_default();
    vec![
        format!("・{}{vowel}", config.vc_pad),
        format!("・{vowel}"),
        format!("{vowel}・"),
        format!("-{}{vowel}・", config.vcv_pad),
        format!("-{}{vowel}", config.vcv_pad),
        initial.into(),
        lyric.into(),
        vowel,
    ]
}

fn presamp_head(
    note: PhonemeNote<'_>,
    previous: Option<&str>,
    next: Option<&str>,
    bank: Option<&Voicebank>,
    config: &crate::PresampConfig,
) -> (String, bool, bool) {
    let lyric = presamp_lyric(config, note.lyric);
    let (_, hint) = split_lyric(note.lyric);
    let initial = format!("-{}{lyric}", config.vcv_pad);
    let previous = previous.map(|previous| presamp_lyric(config, previous));
    let mut pre_c = false;
    let mut simple = false;
    let mut tests;
    if hint.as_deref().is_some_and(|hint| !hint.is_empty()) {
        tests = vec![lyric.clone()];
    } else if let Some(previous) = previous {
        let previous_alias = presamp_alias(config, &previous);
        let (previous_vowel, previous_consonant, _) = presamp_symbols(config, &previous_alias);
        let vc_stop = |text: &str| {
            text.strip_suffix('・').is_some_and(|prefix| {
                prefix.strip_suffix(&config.vc_pad).is_some_and(|prefix| {
                    prefix
                        .chars()
                        .last()
                        .is_some_and(|ch| "aiueonN".contains(ch))
                })
            })
        };
        if previous == "・" || vc_stop(&previous) {
            tests = presamp_glottal_cv(config, &lyric, &initial);
        } else if previous.contains('っ') {
            tests = vec![lyric.clone(), initial];
        } else if previous_vowel.is_some() || previous_consonant.is_some() {
            if lyric.contains('・') {
                if vc_stop(&lyric) {
                    tests = vec![lyric.clone()];
                    simple = bank
                        .and_then(|bank| presamp_oto(bank, note, &tests, false))
                        .is_some();
                } else if lyric == "・" && previous_vowel.is_some() {
                    tests = vec![
                        format!("{}{}・", previous_vowel.unwrap(), config.vc_pad),
                        lyric.clone(),
                    ];
                    simple = bank
                        .and_then(|bank| presamp_oto(bank, note, &tests, false))
                        .is_some();
                } else {
                    tests = Vec::new();
                    if let Some(vowel) = previous_vowel {
                        let vowel_upper = lyric
                            .chars()
                            .find(|ch| "あいうえおんン".contains(*ch))
                            .map(|ch| ch.to_string())
                            .unwrap_or_default();
                        tests.extend([
                            format!("{vowel}{}{lyric}", config.vcv_pad),
                            format!("{vowel}{}{vowel_upper}・", config.vcv_pad),
                            format!("{vowel}{}・{vowel_upper}", config.vcv_pad),
                        ]);
                    }
                }
                if !simple {
                    tests.extend(presamp_glottal_cv(config, &lyric, &initial));
                }
            } else if presamp_symbols(config, &lyric).2 {
                tests = vec![lyric.clone(), initial];
            } else if let Some(vowel) = previous_vowel {
                if lyric == "っ" && next.is_some() {
                    tests = vec![
                        format!("{vowel}{}{lyric}", config.vcv_pad),
                        format!("{vowel}{}{lyric}", config.vc_pad),
                    ];
                    let next_alias = presamp_alias(config, &presamp_lyric(config, next.unwrap()));
                    if let Some(consonant) = presamp_symbols(config, &next_alias).1 {
                        tests.push(format!("{vowel}{}{consonant}", config.vc_pad));
                    }
                    tests.push(lyric.clone());
                    simple = bank
                        .and_then(|bank| presamp_oto(bank, note, &tests, false))
                        .is_some();
                } else {
                    tests = vec![
                        format!("{vowel}{}{lyric}", config.vcv_pad),
                        format!("{vowel}{}{lyric}", config.vc_pad),
                        format!("*{}{lyric}", config.vc_pad),
                        lyric.clone(),
                    ];
                }
            } else {
                tests = vec![lyric.clone(), initial];
            }
        } else {
            pre_c = true;
            tests = vec![initial, lyric.clone()];
        }
    } else {
        pre_c = true;
        if lyric.contains('・') {
            let vowel = lyric
                .chars()
                .find(|ch| "あいうえおんン".contains(*ch))
                .map(|ch| ch.to_string())
                .unwrap_or_default();
            tests = vec![
                format!("-{}{vowel}・", config.vcv_pad),
                format!("・{}{vowel}", config.vc_pad),
                format!("{vowel}・"),
                format!("・{vowel}"),
                format!("-{}{vowel}", config.vcv_pad),
                initial,
                lyric.clone(),
            ];
        } else {
            tests = vec![initial, lyric.clone()];
        }
    }
    let alias = bank
        .and_then(|bank| presamp_oto(bank, note, &tests, false))
        .map_or(lyric, |oto| oto.alias.clone());
    (alias, pre_c, simple)
}

#[derive(Clone, Copy)]
pub struct PhonemeNote<'a> {
    pub lyric: &'a str,
    pub tone: i32,
    pub tone_shift: i32,
    pub color: &'a str,
    pub alternate: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhonemeExpression {
    pub abbr: String,
    pub value: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedPhoneme {
    pub index: usize,
    pub phoneme: String,
    pub position: i32,
    pub expressions: Vec<PhonemeExpression>,
}

#[derive(Clone, Copy, Debug)]
pub struct ExpressionValidationDescriptor {
    pub type_code: u8,
    pub min: f32,
    pub max: f32,
}

/// Validate an expression suggested by a UTAU phonemizer.
pub fn accepts_phonemizer_expression(
    abbr: &str,
    value: f32,
    descriptor: Option<ExpressionValidationDescriptor>,
    voice_color_count: usize,
) -> bool {
    if abbr == "clr" {
        return voice_color_count > 0
            && value.is_finite()
            && value >= 0.
            && value <= voice_color_count.saturating_sub(1) as f32;
    }
    descriptor.is_some_and(|descriptor| {
        descriptor.type_code != 2
            && descriptor.type_code != 3
            && value.is_finite()
            && descriptor.min <= value
            && value <= descriptor.max
    })
}

impl GeneratedPhoneme {
    pub fn new(index: usize, phoneme: String, position: i32) -> Self {
        Self {
            index,
            phoneme,
            position,
            expressions: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct PhonemeAttributes<'a> {
    pub tone_shift: i32,
    pub color: &'a str,
    pub alternate: Option<i32>,
}

/// Editor-neutral phoneme and expression inputs for one score note.
#[derive(Clone, Copy)]
pub struct PhonemeNoteInput<'a> {
    pub lyric: &'a str,
    pub tone: i32,
    pub tone_shift: Option<i32>,
    pub alternate: Option<i32>,
    pub color: Option<&'a str>,
    pub has_color_expression: bool,
    pub track_color: Option<&'a str>,
}

impl<'a> PhonemeNoteInput<'a> {
    fn phoneme_note(self) -> PhonemeNote<'a> {
        PhonemeNote {
            lyric: if self.lyric.is_empty() {
                "a"
            } else {
                self.lyric
            },
            tone: self.tone,
            tone_shift: self.tone_shift.unwrap_or(0),
            alternate: self.alternate.filter(|&value| value != 0),
            color: self.color.or(self.track_color).unwrap_or(""),
        }
    }

    fn presamp_note(
        self,
        parent_tone_shift: i32,
        parent_alternate: Option<i32>,
        parent_color: &'a str,
    ) -> PhonemeNote<'a> {
        let color = if !self.has_color_expression && self.track_color.is_none() {
            parent_color
        } else {
            self.color.or(self.track_color).unwrap_or("")
        };
        PhonemeNote {
            lyric: if self.lyric.is_empty() {
                "a"
            } else {
                self.lyric
            },
            tone: self.tone,
            tone_shift: self.tone_shift.unwrap_or(parent_tone_shift),
            alternate: self
                .alternate
                .map(|value| (value != 0).then_some(value))
                .unwrap_or(parent_alternate),
            color,
        }
    }
}

fn presamp_attributes<'a>(
    input: PhonemeNoteInput<'a>,
    main: PhonemeNote<'a>,
    parent_tone_shift: i32,
    parent_alternate: Option<i32>,
    parent_color: &'a str,
) -> PhonemeAttributes<'a> {
    let mut attributes = input.presamp_note(parent_tone_shift, parent_alternate, parent_color);
    if input.tone_shift.is_none() {
        attributes.tone_shift = main.tone_shift;
    }
    if !input.has_color_expression {
        attributes.color = main.color;
    }
    PhonemeAttributes {
        tone_shift: attributes.tone_shift,
        alternate: attributes.alternate,
        color: attributes.color,
    }
}

#[derive(Clone, Copy)]
pub struct PhonemeScoreNoteInput<'a> {
    pub position: i32,
    pub duration: i32,
    pub phonemizer_id: Option<&'a str>,
    pub note: PhonemeNoteInput<'a>,
    pub vc: PhonemeNoteInput<'a>,
    pub pre_c: PhonemeNoteInput<'a>,
    pub velocity: Option<i32>,
}

pub struct GeneratedPhonemeGroup {
    pub notes: Range<usize>,
    pub phonemes: Vec<GeneratedPhoneme>,
}

pub struct PhonemePartInput<'a, Tick, PresampTick, Duration> {
    pub notes: &'a [PhonemeScoreNoteInput<'a>],
    pub track_phonemizer_id: &'a str,
    pub part_start_tick: i32,
    pub bank: Option<&'a Voicebank>,
    pub parent_tone_shift: i32,
    pub parent_alternate: Option<i32>,
    pub parent_color: &'a str,
    pub parent_velocity: f64,
    pub ms_to_ticks: Tick,
    pub presamp_ms_to_ticks: PresampTick,
    pub ms_duration: Duration,
}

struct PhonemeGroupInput<'a> {
    phonemizer_id: Option<&'a str>,
    note_position: i32,
    group_end: i32,
    duration: i32,
    note: PhonemeNoteInput<'a>,
    vc: PhonemeNoteInput<'a>,
    pre_c: PhonemeNoteInput<'a>,
    parent_tone_shift: i32,
    parent_alternate: Option<i32>,
    parent_color: &'a str,
    previous: Option<&'a str>,
    next: Option<PhonemeNoteInput<'a>>,
    next_velocity: i32,
    next_presamp_velocity: f64,
    leading_limit: Option<i32>,
    velocity: f64,
}

/// Generate UTAU phones for contiguous score groups in reverse UTAU
/// order, including the Japanese legacy phonemizer timing policies.
pub fn process_part_output<'a, Tick, PresampTick, Duration>(
    input: PhonemePartInput<'a, Tick, PresampTick, Duration>,
) -> Vec<GeneratedPhonemeGroup>
where
    Tick: Fn(f64) -> i32,
    PresampTick: Fn(f64, f64) -> i32,
    Duration: Fn(i32) -> f64,
{
    let PhonemePartInput {
        notes,
        track_phonemizer_id,
        part_start_tick,
        bank,
        parent_tone_shift,
        parent_alternate,
        parent_color,
        parent_velocity,
        ms_to_ticks,
        presamp_ms_to_ticks,
        ms_duration,
    } = input;
    let note_groups = note_groups(
        notes
            .iter()
            .map(|note| (note.position, note.duration, note.note.lyric)),
    );
    let mut contexts = Vec::with_capacity(note_groups.len());
    for (group_index, range) in note_groups.iter().enumerate() {
        let group_notes = &notes[range.clone()];
        let note = &group_notes[0];
        let prior_group = group_index.checked_sub(1).map(|index| &note_groups[index]);
        let previous_group = prior_group.filter(|previous| {
            let previous_note = &notes[previous.end - 1];
            previous_note
                .position
                .saturating_add(previous_note.duration)
                >= note.position
        });
        let previous = previous_group.map(|previous| notes[previous.start].note.lyric);
        let next_note = note_groups
            .get(group_index + 1)
            .map(|next| &notes[next.start])
            .filter(|next| {
                group_notes.last().is_some_and(|last| {
                    last.position.saturating_add(last.duration) >= next.position
                })
            });
        let leading_limit = prior_group.map(|previous| {
            if previous_group.is_some() {
                notes[previous.start].duration / 2
            } else {
                note.position.saturating_sub(
                    notes[previous.start]
                        .position
                        .saturating_add(notes[previous.start].duration),
                )
            }
        });
        let group_end = group_notes.last().map_or(note.position, |last| {
            last.position.saturating_add(last.duration)
        });
        contexts.push(PhonemeGroupInput {
            phonemizer_id: note.phonemizer_id,
            note_position: note.position,
            group_end,
            duration: group_notes
                .iter()
                .map(|note| note.duration)
                .fold(0_i32, i32::saturating_add),
            note: note.note,
            vc: note.vc,
            pre_c: note.pre_c,
            parent_tone_shift,
            parent_alternate,
            parent_color,
            previous,
            next: next_note.map(|next| next.note),
            next_velocity: next_note.and_then(|next| next.velocity).unwrap_or(100),
            next_presamp_velocity: next_note
                .and_then(|next| next.velocity)
                .map(f64::from)
                .unwrap_or(parent_velocity),
            leading_limit,
            velocity: note.velocity.map(f64::from).unwrap_or(parent_velocity),
        });
    }

    let mut generated = (0..contexts.len())
        .map(|_| None)
        .collect::<Vec<Option<GeneratedPhonemeGroup>>>();
    let mut next_generated_start = None;

    for index in (0..contexts.len()).rev() {
        let group = &contexts[index];
        let kind = group
            .phonemizer_id
            .and_then(Phonemizer::from_id)
            .or_else(|| Phonemizer::from_id(track_phonemizer_id))
            .unwrap_or_default();
        let note = group.note.phoneme_note();
        let presamp_note = group.note.presamp_note(
            group.parent_tone_shift,
            group.parent_alternate,
            group.parent_color,
        );
        let phones = match kind {
            Phonemizer::JapaneseCvvc => process_japanese_cvvc_output(
                note,
                {
                    let vc = group.vc.phoneme_note();
                    PhonemeAttributes {
                        tone_shift: vc.tone_shift,
                        alternate: vc.alternate,
                        color: vc.color,
                    }
                },
                group.previous,
                group
                    .next
                    .map(|next| (next.phoneme_note(), group.next_velocity)),
                group.duration,
                &ms_to_ticks,
                bank,
            ),
            Phonemizer::JapanesePresamp => {
                let end_pushback = next_generated_start
                    .map(|start: i32| start.saturating_sub(group.group_end).min(0))
                    .unwrap_or(0);
                let end_tick = f64::from(part_start_tick)
                    + f64::from(group.group_end.saturating_add(end_pushback));
                process_japanese_presamp_output(
                    PresampContext {
                        note: presamp_note,
                        vc: presamp_attributes(
                            group.vc,
                            presamp_note,
                            group.parent_tone_shift,
                            group.parent_alternate,
                            group.parent_color,
                        ),
                        pre_c: presamp_attributes(
                            group.pre_c,
                            presamp_note,
                            group.parent_tone_shift,
                            group.parent_alternate,
                            group.parent_color,
                        ),
                        previous: group.previous,
                        next: group.next.map(|next| {
                            (
                                next.presamp_note(
                                    group.parent_tone_shift,
                                    group.parent_alternate,
                                    group.parent_color,
                                ),
                                group.next_presamp_velocity,
                            )
                        }),
                        duration: group.duration.saturating_add(end_pushback),
                        leading_limit: group.leading_limit,
                        velocity: group.velocity,
                    },
                    |ms| presamp_ms_to_ticks(end_tick, ms),
                    &ms_duration,
                    bank,
                )
            }
            _ => kind.process_output(note, group.previous, bank),
        };

        next_generated_start = phones
            .first()
            .map(|phone| group.note_position.saturating_add(phone.position));
        generated[index] = Some(GeneratedPhonemeGroup {
            notes: note_groups[index].clone(),
            phonemes: phones,
        });
    }

    generated.into_iter().flatten().collect()
}

/// Generates the indexed CV and optional VC phones used by UTAU's legacy
/// Japanese CVVC phonemizer. The supplied next lyric is the next real note in
/// the part; VC insertion is omitted when it has a phonetic hint.
pub fn process_japanese_cvvc(
    note: PhonemeNote<'_>,
    vc: PhonemeAttributes<'_>,
    previous: Option<&str>,
    next: Option<(PhonemeNote<'_>, i32)>,
    note_duration: i32,
    ms_to_ticks: impl Fn(f64) -> i32,
    bank: Option<&Voicebank>,
) -> Vec<(usize, String, i32)> {
    let (lyric, hint) = split_lyric(note.lyric);
    let current = match hint.as_deref().filter(|text| !text.is_empty()) {
        Some(hint) => normalize_kana(hint),
        None => normalize_cvvc_lyric(&lyric),
    };
    let tone = note.tone.saturating_add(note.tone_shift);
    let mapped = |tests: &[String],
                  test_tone: i32,
                  color: &str,
                  alternate: Option<i32>,
                  require_color: bool| {
        let bank = bank?;
        let candidates: Vec<_> = tests
            .iter()
            .filter_map(|test| {
                alternate
                    .and_then(|alt| bank.mapped_oto(&format!("{test}{alt}"), test_tone, color))
                    .or_else(|| bank.mapped_oto(test, test_tone, color))
            })
            .collect();
        candidates
            .iter()
            .find(|oto| bank.is_color_match(&oto.alias, color))
            .copied()
            .or_else(|| {
                (!require_color)
                    .then(|| candidates.first().copied())
                    .flatten()
            })
    };

    let first = if hint.as_deref().is_some_and(|text| !text.is_empty()) {
        mapped(&[current.clone()], tone, note.color, note.alternate, false)
    } else if previous.is_none() {
        mapped(
            &[format!("- {current}"), current.clone()],
            tone,
            note.color,
            note.alternate,
            false,
        )
    } else if is_cvvc_vowel_or_consonant(&current) {
        let previous_lyric = previous.unwrap_or_default();
        let (previous_lyric, previous_hint) = split_lyric(previous_lyric);
        let previous_lyric = match previous_hint.as_deref().filter(|text| !text.is_empty()) {
            Some(hint) => normalize_kana(hint),
            None => normalize_cvvc_lyric(&previous_lyric),
        };
        previous_lyric
            .chars()
            .last()
            .and_then(cvvc_vowel)
            .and_then(|vowel| {
                mapped(
                    &[
                        format!("{vowel} {current}"),
                        format!("* {current}"),
                        current.clone(),
                    ],
                    tone,
                    note.color,
                    note.alternate,
                    false,
                )
            })
    } else {
        mapped(
            &[format!("* {current}"), current.clone()],
            tone,
            note.color,
            note.alternate,
            false,
        )
    };
    let mut result = vec![(
        0,
        first.map_or_else(|| current.clone(), |oto| oto.alias.clone()),
        0,
    )];

    let Some((next_note, next_velocity)) = next else {
        return result;
    };
    let (next_lyric, next_hint) = split_lyric(next_note.lyric);
    let next_lyric = normalize_cvvc_lyric(&next_lyric);
    if next_hint.as_deref().is_some_and(|text| !text.is_empty())
        || (next_lyric.chars().count() == 1 && is_cvvc_plain_vowel(&next_lyric))
    {
        return result;
    }
    let vowel = current.chars().last().and_then(cvvc_vowel).unwrap_or("");
    let Some(consonant) = cvvc_consonant(&next_lyric) else {
        return result;
    };
    let vc_tests = [
        format!("{vowel} {consonant}"),
        cvvc_substitute(consonant).map_or_else(String::new, |sub| format!("{vowel} {sub}")),
    ];
    let vc_alias = mapped(
        &vc_tests,
        note.tone.saturating_add(vc.tone_shift),
        vc.color,
        vc.alternate,
        true,
    );
    let Some(vc_alias) = vc_alias else {
        return result;
    };

    let mut vc_length = 120;
    if let Some(oto) = bank.and_then(|bank| {
        bank.mapped_oto(
            &next_lyric,
            next_note.tone.saturating_add(next_note.tone_shift),
            next_note.color,
        )
    }) {
        vc_length = ms_to_ticks(if oto.overlap_ms < 0. {
            oto.preutter_ms - oto.overlap_ms
        } else {
            oto.preutter_ms
        });
    }
    // UTAU applies the next note's consonant stretch ratio to this length.
    let vc_length = (vc_length as f64 * VoiceSample::stretch(next_velocity))
        .min((note_duration / 2) as f64)
        .round_ties_even() as i32;
    result.push((1, vc_alias.alias.clone(), note_duration - vc_length));
    result
}

pub fn process_japanese_cvvc_output(
    note: PhonemeNote<'_>,
    vc: PhonemeAttributes<'_>,
    previous: Option<&str>,
    next: Option<(PhonemeNote<'_>, i32)>,
    note_duration: i32,
    ms_to_ticks: impl Fn(f64) -> i32,
    bank: Option<&Voicebank>,
) -> Vec<GeneratedPhoneme> {
    process_japanese_cvvc(note, vc, previous, next, note_duration, ms_to_ticks, bank)
        .into_iter()
        .map(|(index, phoneme, position)| GeneratedPhoneme::new(index, phoneme, position))
        .collect()
}

fn normalize_cvvc_lyric(text: &str) -> String {
    let normalized = normalize_kana(text);
    crate::romaji_alias(&normalized).unwrap_or(normalized)
}

fn is_cvvc_plain_vowel(lyric: &str) -> bool {
    matches!(lyric, "あ" | "い" | "う" | "え" | "お" | "を" | "ん" | "ン")
}

fn is_cvvc_vowel_or_consonant(lyric: &str) -> bool {
    is_cvvc_plain_vowel(lyric)
        || [
            "息", "吸", "R", "-", "k", "ky", "g", "gy", "s", "sh", "z", "j", "t", "ch", "ty", "ts",
            "d", "dy", "n", "ny", "h", "hy", "f", "b", "by", "p", "py", "m", "my", "y", "r", "4",
            "ry", "w", "v", "ng", "l", "・", "B", "H",
        ]
        .contains(&lyric)
}

fn cvvc_vowel(c: char) -> Option<&'static str> {
    // JapaneseCVVCPhonemizer's vowelLookup contains kana (including ・),
    // while the shared VCV helper also recognizes romanized vowels.
    match c {
        '・' => Some("・"),
        c if !c.is_ascii() => tail_vowel(c),
        _ => None,
    }
}

fn cvvc_consonant(lyric: &str) -> Option<&'static str> {
    // Keep UTAU's first-character lookup before its two-character lookup.
    let map = [
        ("ch", "ち,ちぇ,ちゃ,ちゅ,ちょ"),
        ("gy", "ぎ,ぎぇ,ぎゃ,ぎゅ,ぎょ"),
        ("ts", "つ,つぁ,つぃ,つぇ,つぉ"),
        ("ty", "てぃ,てぇ,てゃ,てゅ,てょ"),
        ("py", "ぴ,ぴぇ,ぴゃ,ぴゅ,ぴょ"),
        ("ry", "り,りぇ,りゃ,りゅ,りょ"),
        ("ly", "リ,リェ,リャ,リュ,リョ"),
        ("ny", "に,にぇ,にゃ,にゅ,にょ"),
        ("r", "ら,る,るぃ,れ,ろ"),
        ("hy", "ひ,ひぇ,ひゃ,ひゅ,ひょ"),
        ("dy", "でぃ,でぇ,でゃ,でゅ,でょ"),
        ("by", "び,びぇ,びゃ,びゅ,びょ"),
        ("b", "ば,ぶ,ぶぃ,べ,ぼ"),
        ("d", "だ,で,ど,どぃ,どぅ"),
        ("g", "が,ぐ,ぐぃ,げ,ご"),
        ("f", "ふ,ふぁ,ふぃ,ふぇ,ふぉ"),
        ("h", "は,はぃ,へ,ほ,ほぅ"),
        ("k", "か,く,くぃ,け,こ"),
        ("j", "じ,じぇ,じゃ,じゅ,じょ,ぢ,ぢぇ,ぢゃ,ぢゅ,ぢょ"),
        ("m", "ま,む,むぃ,め,も"),
        ("n", "な,ぬ,ぬぃ,ね,の"),
        ("p", "ぱ,ぷ,ぷぃ,ぺ,ぽ"),
        ("s", "さ,す,すぃ,せ,そ"),
        ("sh", "し,しぇ,しゃ,しゅ,しょ"),
        ("t", "た,て,と,とぃ,とぅ"),
        ("v", "ヴ,ヴぁ,ヴぃ,ヴぅ,ヴぇ,ヴぉ"),
        ("ky", "き,きぇ,きゃ,きゅ,きょ"),
        ("w", "うぃ,うぅ,うぇ,うぉ,わ,ゐ,ゑ,を,ヰ,ヱ"),
        ("y", "いぃ,いぇ,や,ゆ,よ"),
        ("z", "ざ,ず,ずぃ,ぜ,ぞ"),
        ("dz", "づ,づぃ"),
        ("my", "み,みぇ,みゃ,みゅ,みょ"),
        (
            "ng",
            "ガ,ギ,グ,ゲ,ゴ,ギェ,ギャ,ギュ,ギョ,カ゜,キ゜,ク゜,ケ゜,コ゜,キ゜ェ,キ゜ャ,キ゜ュ,キ゜ョ",
        ),
        ("l", "ラ,ル,レ,ロ"),
        ("・", "・あ,・い,・う,・え,・お,・ん,・を,・ン"),
    ];
    let mut chars = lyric.chars();
    let first = chars.next()?.to_string();
    let second: String = lyric.chars().take(2).collect();
    [first, second].iter().find_map(|key| {
        map.iter().find_map(|(consonant, aliases)| {
            aliases
                .split(',')
                .any(|alias| alias == key)
                .then_some(*consonant)
        })
    })
}

fn cvvc_substitute(consonant: &str) -> Option<&'static str> {
    match consonant {
        "ty" | "ch" | "ts" => Some("t"),
        "j" | "dy" => Some("d"),
        "gy" => Some("g"),
        "ky" => Some("k"),
        "py" => Some("p"),
        "ny" => Some("n"),
        "ry" => Some("r"),
        "my" => Some("m"),
        "hy" | "f" => Some("h"),
        "by" | "v" => Some("b"),
        "dz" => Some("z"),
        "l" => Some("r"),
        "ly" => Some("l"),
        _ => None,
    }
}

pub fn split_lyric(text: &str) -> (String, Option<String>) {
    if let Some(start) = text.find('[')
        && let Some(end) = text.rfind(']')
        && start < end
    {
        (
            format!("{}{}", &text[..start], &text[end + 1..])
                .trim()
                .to_owned(),
            Some(text[start + 1..end].trim().to_owned()),
        )
    } else {
        (text.trim().to_owned(), None)
    }
}

pub fn is_continuation_lyric(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('+') || matches!(text, "-" | "–" | "—" | "－" | "ー" | "~" | "～")
}

fn tail_vowel(c: char) -> Option<&'static str> {
    [
        (
            "a",
            "ぁあかがさざただなはばぱまゃやらわァアカガサザタダナハバパマャヤラワa",
        ),
        (
            "e",
            "ぇえけげせぜてでねへべぺめれゑェエケゲセゼテデネヘベペメレヱe",
        ),
        (
            "i",
            "ぃいきぎしじちぢにひびぴみりゐィイキギシジチヂニヒビピミリヰi",
        ),
        (
            "o",
            "ぉおこごそぞとどのほぼぽもょよろをォオコゴソゾトドノホボポモョヨロヲo",
        ),
        ("n", "んn"),
        (
            "u",
            "ぅうくぐすずつづぬふぶぷむゅゆるゥウクグスズツヅヌフブプムュユルヴu",
        ),
        ("N", "ン"),
    ]
    .into_iter()
    .find_map(|(vowel, chars)| chars.contains(c).then_some(vowel))
}

fn normalize_kana(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        let bases = match c {
            '\u{3099}' => {
                "うかきくけこさしすせそたちつてとはひふへほウカキクケコサシスセソタチツテトハヒフヘホワヰヱヲ"
            }
            '\u{309a}' => "はひふへほハヒフヘホ",
            _ => "",
        };
        if let Some(previous) = result.chars().last()
            && let Some(index) = bases.chars().position(|base| base == previous)
        {
            let composed = if c == '\u{3099}' {
                "ゔがぎぐげござじずぜぞだぢづでどばびぶべぼヴガギグゲゴザジズゼゾダヂヅデドバビブベボヷヸヹヺ"
            } else {
                "ぱぴぷぺぽパピプペポ"
            };
            result.pop();
            result.push(composed.chars().nth(index).unwrap());
        } else {
            result.push(c);
        }
    }
    result
}

/// UTAU UVoicePart.Validate groups only contiguous extender notes.
pub fn note_groups<'a>(notes: impl IntoIterator<Item = (i32, i32, &'a str)>) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    let mut previous_end = None;
    for (index, (position, duration, lyric)) in notes.into_iter().enumerate() {
        let extender = previous_end == Some(position) && is_continuation_lyric(lyric);
        if previous_end.is_some_and(|end| end > position) {
            // UTAU marks overlapping notes as errors and excludes them from
            // phonemizer requests. Their contiguous extenders are excluded too.
        } else if extender {
            if let Some(group) = groups.last_mut().filter(|group| group.end == index) {
                group.end = index + 1;
            }
        } else {
            groups.push(index..index + 1);
        }
        previous_end = Some(position.saturating_add(duration));
    }
    groups
}

/// Clamp generated phone offsets so every earlier phone ends 10 ticks before the next.
pub fn clamp_phone_offsets(phones: &mut [(i32, i32)]) {
    for index in (0..phones.len().saturating_sub(1)).rev() {
        let (current_position, current_offset) = phones[index];
        let (next_position, next_offset) = phones[index + 1];
        let limit = next_position.saturating_add(next_offset).saturating_sub(10);
        phones[index].1 = current_offset.min(limit.saturating_sub(current_position));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OtoSample, Subbank, VoicebankInfo};

    fn bank(aliases: &[&str]) -> Voicebank {
        Voicebank {
            root: Default::default(),
            presamp_cache: Default::default(),
            info: VoicebankInfo::default(),
            samples: aliases
                .iter()
                .map(|alias| OtoSample {
                    alias: (*alias).into(),
                    wav: Default::default(),
                    offset_ms: 0.,
                    consonant_ms: 0.,
                    cutoff_ms: 0.,
                    preutter_ms: 0.,
                    overlap_ms: 0.,
                })
                .collect(),
            aliases: aliases
                .iter()
                .enumerate()
                .map(|(i, alias)| ((*alias).into(), i))
                .collect(),
        }
    }

    fn note(lyric: &str) -> PhonemeNote<'_> {
        PhonemeNote {
            lyric,
            tone: 60,
            tone_shift: 0,
            alternate: None,
            color: "",
        }
    }

    fn score_note(position: i32, duration: i32, lyric: &str) -> PhonemeScoreNoteInput<'_> {
        let input = PhonemeNoteInput {
            lyric,
            tone: 60,
            tone_shift: None,
            alternate: None,
            color: None,
            has_color_expression: false,
            track_color: None,
        };
        PhonemeScoreNoteInput {
            position,
            duration,
            phonemizer_id: None,
            note: input,
            vc: input,
            pre_c: input,
            velocity: None,
        }
    }

    #[test]
    fn phonemizer_expression_validation_uses_scalar_ranges_and_color_count() {
        let descriptor = ExpressionValidationDescriptor {
            type_code: 0,
            min: 0.,
            max: 200.,
        };
        assert!(accepts_phonemizer_expression(
            "vel",
            120.,
            Some(descriptor),
            0
        ));
        assert!(!accepts_phonemizer_expression(
            "vel",
            201.,
            Some(descriptor),
            0
        ));
        assert!(!accepts_phonemizer_expression(
            "vel",
            f32::NAN,
            Some(descriptor),
            0
        ));
        assert!(!accepts_phonemizer_expression(
            "vel",
            100.,
            Some(ExpressionValidationDescriptor {
                type_code: 2,
                ..descriptor
            }),
            0
        ));
        assert!(accepts_phonemizer_expression("clr", 1., None, 2));
        assert!(!accepts_phonemizer_expression("clr", 2., None, 2));
        assert!(!accepts_phonemizer_expression("clr", 0., None, 0));
    }

    #[test]
    fn part_output_groups_extenders_and_preserves_score_order() {
        let notes = [
            score_note(0, 480, "a"),
            score_note(480, 240, "+~"),
            score_note(720, 240, "i"),
        ];

        let groups = process_part_output(PhonemePartInput {
            notes: &notes,
            track_phonemizer_id: Phonemizer::Default.id(),
            part_start_tick: 0,
            bank: None,
            parent_tone_shift: 0,
            parent_alternate: None,
            parent_color: "",
            parent_velocity: 100.,
            ms_to_ticks: |_| 0,
            presamp_ms_to_ticks: |_, _| 0,
            ms_duration: |duration| duration as f64,
        });

        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].notes, 0..2);
        assert_eq!(groups[0].phonemes[0].phoneme, "a");
        assert_eq!(groups[1].notes, 2..3);
        assert_eq!(groups[1].phonemes[0].phoneme, "i");
    }

    #[test]
    fn part_output_runs_japanese_presamp_with_engine_owned_group_context() {
        let notes = [score_note(0, 480, "a"), score_note(480, 240, "+")];
        let bank = bank(&["- あ"]);

        let groups = process_part_output(PhonemePartInput {
            notes: &notes,
            track_phonemizer_id: Phonemizer::JapanesePresamp.id(),
            part_start_tick: 0,
            bank: Some(&bank),
            parent_tone_shift: 0,
            parent_alternate: None,
            parent_color: "",
            parent_velocity: 100.,
            ms_to_ticks: |_| 0,
            presamp_ms_to_ticks: |_, _| 0,
            ms_duration: |duration| duration as f64,
        });

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].notes, 0..2);
        assert_eq!(groups[0].phonemes[0].phoneme, "- あ");
    }

    #[test]
    fn presamp_note_inputs_apply_parent_defaults_inside_the_engine() {
        let inherited = PhonemeNoteInput {
            lyric: "あ",
            tone: 60,
            tone_shift: None,
            alternate: None,
            color: None,
            has_color_expression: false,
            track_color: None,
        }
        .presamp_note(3, Some(2), "soft");
        assert_eq!(inherited.tone_shift, 3);
        assert_eq!(inherited.alternate, Some(2));
        assert_eq!(inherited.color, "soft");

        let explicit_zero = PhonemeNoteInput {
            tone_shift: Some(0),
            alternate: Some(0),
            has_color_expression: true,
            ..PhonemeNoteInput {
                lyric: "あ",
                tone: 60,
                tone_shift: None,
                alternate: None,
                color: None,
                has_color_expression: false,
                track_color: None,
            }
        }
        .presamp_note(3, Some(2), "soft");
        assert_eq!(explicit_zero.tone_shift, 0);
        assert_eq!(explicit_zero.alternate, None);
        assert_eq!(explicit_zero.color, "");
    }

    #[test]
    fn vcv_uses_neighbour_vowel_hint_and_ordered_fallbacks() {
        let kind = Phonemizer::JapaneseVcv;
        let bank = bank(&["- な", "a な", "* な", "な", "special", "- が"]);
        assert_eq!(kind.process(note("な"), None, Some(&bank)), "- な");
        assert_eq!(kind.process(note("な"), Some("きゃ"), Some(&bank)), "a な");
        assert_eq!(
            kind.process(note("な"), Some("き [a]"), Some(&bank)),
            "a な"
        );
        assert_eq!(
            kind.process(note("な [special]"), Some("あ"), Some(&bank)),
            "special"
        );
        assert_eq!(
            kind.process(note("な [missing]"), Some("あ"), Some(&bank)),
            "a な"
        );
        assert_eq!(kind.process(note("な"), Some("い"), Some(&bank)), "* な");
        assert_eq!(kind.process(note("か\u{3099}"), None, Some(&bank)), "- が");
        assert_eq!(kind.process(note("ら"), None, Some(&bank)), "ら");
        assert_eq!(
            Phonemizer::Default.process(note("な [special]"), None, Some(&bank)),
            "な"
        );
    }

    #[test]
    fn default_falls_back_to_romaji_kana_and_context_aliases() {
        let bank = bank(&["- あ", "- い", "- な", "あ", "a な"]);
        assert_eq!(
            Phonemizer::Default.process(note("a"), None, Some(&bank)),
            "あ"
        );
        assert_eq!(
            Phonemizer::Default.process(note("い"), None, Some(&bank)),
            "- い"
        );
        assert_eq!(
            Phonemizer::Default.process(note("na"), None, Some(&bank)),
            "- な"
        );
    }

    #[test]
    fn cvvc_normalizes_romaji_and_builds_context_and_vc_aliases() {
        let bank = bank(&["- あ", "a い", "か", "a k"]);
        let first = process_japanese_cvvc(
            note("a"),
            PhonemeAttributes::default(),
            None,
            Some((note("ka"), 100)),
            480,
            |ms| ms.round() as i32,
            Some(&bank),
        );
        assert_eq!(
            first
                .iter()
                .map(|(index, alias, _)| (*index, alias.as_str()))
                .collect::<Vec<_>>(),
            [(0, "- あ"), (1, "a k")]
        );
        let second = process_japanese_cvvc(
            note("i"),
            PhonemeAttributes::default(),
            Some("a"),
            None,
            480,
            |ms| ms.round() as i32,
            Some(&bank),
        );
        assert_eq!(
            second
                .iter()
                .map(|(_, alias, _)| alias.as_str())
                .collect::<Vec<_>>(),
            ["a い"]
        );
    }

    #[test]
    fn teto_presamp_id_uses_kana_vcv_aliases_for_romaji_lyrics() {
        let kind =
            Phonemizer::from_id("OpenUtau.Plugin.Builtin.JapanesePresampPhonemizer").unwrap();
        let bank = bank(&["- あ", "a な"]);
        assert_eq!(kind, Phonemizer::JapanesePresamp);
        assert_eq!(kind.process(note("a"), None, Some(&bank)), "- あ");
        assert_eq!(kind.process(note("na"), Some("a"), Some(&bank)), "a な");
    }

    fn presamp_context<'a>(lyric: &'a str) -> PresampContext<'a> {
        PresampContext {
            note: note(lyric),
            vc: PhonemeAttributes::default(),
            pre_c: PhonemeAttributes::default(),
            previous: None,
            next: None,
            duration: 480,
            leading_limit: None,
            velocity: 100.0,
        }
    }

    #[test]
    fn presamp_respects_table_order_replacements_and_exact_priorities() {
        let config = crate::PresampConfig::parse(
            "[VOWEL]\na=あ=あ,か\ni=い=か\n[CONSONANT]\nk=か\ng=か\n[PRIORITY]\nか\n[REPLACE]\nx=y\ny=か\n",
        );
        assert_eq!(presamp_lyric(&config, "x"), "か");
        assert_eq!(presamp_lyric(&config, "x [x]"), "x");
        assert_eq!(presamp_symbols(&config, "か"), (Some("i"), Some("k"), true));
        assert_eq!(presamp_symbols(&config, "k"), (None, Some("k"), false));
    }

    #[test]
    fn presamp_omits_vc_when_next_alias_already_contains_vowel() {
        let mut bank = bank(&["- あ", "a_か", "a_k"]);
        bank.info.presamp.vc_pad = "_".into();
        let mut context = presamp_context("あ");
        context.next = Some((note("か"), 100.0));
        let phones = process_japanese_presamp_output(context, |_| -120, |_| 500.0, Some(&bank));
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].phoneme, "- あ");
    }

    #[test]
    fn presamp_small_tsu_prefers_stop_alias_before_next_consonant() {
        let bank = bank(&["a っ", "a k", "っ"]);
        let mut context = presamp_context("っ");
        context.previous = Some("あ");
        context.next = Some((note("か"), 100.0));
        let phones = process_japanese_presamp_output(context, |_| -120, |_| 500.0, Some(&bank));
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].phoneme, "a っ");
    }

    #[test]
    fn presamp_preconsonant_uses_main_preutter_velocity_and_gap_limit() {
        let mut bank = bank(&["な", "- n"]);
        bank.samples[0].preutter_ms = 100.0;
        bank.samples[1].preutter_ms = 300.0;
        let mut context = presamp_context("な");
        context.velocity = 200.0;
        context.leading_limit = Some(40);
        let phones = process_japanese_presamp_output(
            context,
            |ms| ms.round_ties_even() as i32,
            |_| 500.0,
            Some(&bank),
        );
        assert_eq!(
            phones
                .iter()
                .map(|phone| (phone.index, phone.phoneme.as_str(), phone.position))
                .collect::<Vec<_>>(),
            [(2, "- n", -40), (0, "な", 0)]
        );
        assert!(phones[0].expressions.contains(&PhonemeExpression {
            abbr: "norm".into(),
            value: 0.0
        }));
    }

    #[test]
    fn presamp_vc_prefers_color_matched_substitution_and_emits_color() {
        let mut bank = bank(&["- あ", "a ch", "a tblue"]);
        bank.info.voice_colors = vec![String::new(), "blue".into()];
        bank.info.subbanks = vec![Subbank {
            color: "blue".into(),
            prefix: String::new(),
            suffix: "blue".into(),
            tones: vec![],
        }];
        let mut context = presamp_context("あ");
        context.vc.color = "blue";
        context.next = Some((note("ちゃ"), 100.0));
        let phones = process_japanese_presamp_output(context, |_| -120, |_| 500.0, Some(&bank));
        assert_eq!(phones.len(), 2);
        assert_eq!(
            (
                phones[1].index,
                phones[1].phoneme.as_str(),
                phones[1].position
            ),
            (1, "a tblue", 360)
        );
        assert!(phones[1].expressions.contains(&PhonemeExpression {
            abbr: "clr".into(),
            value: 1.0
        }));
    }

    #[test]
    fn mapping_honours_alternate_tone_shift_and_preferred_color() {
        let mut bank = bank(&["- な", "a な", "* なblue", "な2", "highな2"]);
        bank.info.subbanks = vec![
            Subbank {
                color: "blue".into(),
                prefix: "".into(),
                suffix: "blue".into(),
                tones: vec![60],
            },
            Subbank {
                color: "".into(),
                prefix: "high".into(),
                suffix: "".into(),
                tones: vec![72],
            },
        ];
        let mut input = note("な");
        input.color = "blue";
        assert_eq!(
            Phonemizer::JapaneseVcv.process(input, Some("あ"), Some(&bank)),
            "* なblue"
        );
        let mut input = note("な");
        input.alternate = Some(2);
        input.tone_shift = 12;
        assert_eq!(
            Phonemizer::Default.process(input, None, Some(&bank)),
            "highな2"
        );
    }

    #[test]
    fn japanese_cvvc_emits_vc_at_the_note_end_using_index_one_mapping() {
        let bank = bank(&["- あ", "あ", "a k2"]);
        let mut vc = PhonemeAttributes::default();
        vc.alternate = Some(2);
        let phones = process_japanese_cvvc(
            note("あ"),
            vc,
            None,
            Some((note("か"), 100)),
            480,
            |_| 120,
            Some(&bank),
        );
        assert_eq!(phones, [(0, "- あ".into(), 0), (1, "a k2".into(), 360)]);
    }

    #[test]
    fn japanese_cvvc_prefers_color_matched_substitution_and_omits_unmatched_vc() {
        let mut bank = bank(&["- あ", "あ", "a ch", "a tblue"]);
        bank.info.subbanks = vec![Subbank {
            color: "blue".into(),
            prefix: String::new(),
            suffix: "blue".into(),
            tones: vec![],
        }];
        let mut vc = PhonemeAttributes::default();
        vc.color = "blue";
        let phones = process_japanese_cvvc(
            note("あ"),
            vc,
            None,
            Some((note("ちゃ"), 100)),
            480,
            |_| 120,
            Some(&bank),
        );
        assert_eq!(phones, [(0, "- あ".into(), 0), (1, "a tblue".into(), 360)]);

        let mut no_match = bank.clone();
        no_match.info.subbanks.clear();
        let phones = process_japanese_cvvc(
            note("あ"),
            vc,
            None,
            Some((note("ちゃ"), 100)),
            480,
            |_| 120,
            Some(&no_match),
        );
        assert_eq!(phones, [(0, "- あ".into(), 0)]);
    }

    #[test]
    fn japanese_cvvc_keeps_empty_vowel_prefix_and_skips_empty_consonant() {
        let first_bank = bank(&["- 息", " 息", " k"]);
        let phones = process_japanese_cvvc(
            note("息"),
            PhonemeAttributes::default(),
            None,
            Some((note("か"), 100)),
            480,
            |_| 120,
            Some(&first_bank),
        );
        assert_eq!(phones, [(0, "- 息".into(), 0), (1, " k".into(), 360)]);

        let bank = bank(&["あ", "a k"]);
        let phones = process_japanese_cvvc(
            note("あ"),
            PhonemeAttributes::default(),
            None,
            Some((note(""), 100)),
            480,
            |_| 120,
            Some(&bank),
        );
        assert_eq!(phones, [(0, "あ".into(), 0)]);
    }

    #[test]
    fn japanese_cvvc_does_not_treat_romanized_hints_as_kana_vowels() {
        let bank = bank(&["a k"]);
        let phones = process_japanese_cvvc(
            note("あ [a]"),
            PhonemeAttributes::default(),
            None,
            Some((note("か"), 100)),
            480,
            |_| 120,
            Some(&bank),
        );

        assert_eq!(phones, [(0, "a".into(), 0)]);
    }

    #[test]
    fn extenders_join_only_the_immediate_contiguous_group_and_skip_overlaps() {
        assert_eq!(note_groups([]), Vec::<Range<usize>>::new());
        assert_eq!(
            note_groups([
                (0, 120, "+"),
                (120, 120, "+2"),
                (240, 120, "a"),
                (360, 120, "+"),
                (480, 120, "+3"),
                (720, 120, "+"),
                (800, 120, "+"),
                (920, 120, "i"),
            ]),
            [0..2, 2..5, 5..6, 7..8]
        );
    }

    #[test]
    fn overlapping_notes_and_their_extenders_are_excluded_from_phonemizer_groups() {
        assert_eq!(
            note_groups([
                (0, 480, "あ"),
                (240, 480, "か"),
                (720, 240, "+"),
                (960, 240, "な"),
            ]),
            [0..1, 3..4]
        );
    }
}
