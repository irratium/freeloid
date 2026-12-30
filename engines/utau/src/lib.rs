use encoding_rs::SHIFT_JIS;
use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use zip::ZipArchive;
pub mod phonemizer;
pub mod resampler;
pub mod worldline;

/// UTAU VoicebankFiles.GetFrqFile: `sample.wav` becomes `sample_wav.frq`.
pub fn source_frq_path(source: &Path) -> PathBuf {
    let mut path = source.with_extension("").into_os_string();
    if let Some(extension) = source.extension() {
        path.push("_");
        path.push(extension);
    }
    path.push(".frq");
    PathBuf::from(path)
}

const MAX_ARCHIVE_ENTRIES: usize = 200_000;
const MAX_ENTRY_SIZE: u64 = 1_073_741_824;
const MAX_ARCHIVE_SIZE: u64 = 4_294_967_296;

#[derive(Clone, Debug)]
pub struct OtoSample {
    pub alias: String,
    pub wav: PathBuf,
    pub offset_ms: f64,
    pub consonant_ms: f64,
    pub cutoff_ms: f64,
    pub preutter_ms: f64,
    pub overlap_ms: f64,
}

#[derive(Clone, Debug, Default)]
pub struct VoicebankInfo {
    pub name: String,
    pub localized_names: HashMap<String, String>,
    pub author: Option<String>,
    pub voice: Option<String>,
    pub image: Option<PathBuf>,
    pub portrait: Option<PathBuf>,
    pub portrait_opacity: f32,
    pub portrait_height: u32,
    pub default_phonemizer: Option<String>,
    pub singer_type: Option<String>,
    pub voice_colors: Vec<String>,
    pub sample_count: usize,
    pub warnings: Vec<String>,
    pub presamp: PresampConfig,
    subbanks: Vec<Subbank>,
}

#[derive(Clone, Debug)]
pub struct PresampVowel {
    pub lower: String,
    pub upper: String,
    pub phonemes: Vec<String>,
    pub volume: i32,
}

#[derive(Clone, Debug)]
pub struct PresampConsonant {
    pub consonant: String,
    pub phonemes: Vec<String>,
    pub no_crossfade: bool,
}

#[derive(Clone, Debug)]
pub struct PresampConfig {
    pub vowels: HashMap<String, PresampVowel>,
    pub consonants: HashMap<String, PresampConsonant>,
    vowel_order: Vec<String>,
    consonant_order: Vec<String>,
    pub priorities: Vec<String>,
    pub replacements: HashMap<String, String>,
    replacement_order: Vec<String>,
    pub vc_pad: String,
    pub vcv_pad: String,
    pub suffix_order: Vec<String>,
    pub nums: Vec<String>,
    pub appends: Vec<String>,
    pub pitches: Vec<String>,
    pub alias_priority: Vec<String>,
    pub alias_priority_append: Vec<String>,
    pub alias_priority_pitch: Vec<String>,
    pub split: bool,
    pub must_vc: bool,
    pub consonant_flags: String,
    pub vc_length_from_cv: bool,
    pub add_ending: i32,
}

impl Default for PresampConfig {
    fn default() -> Self {
        let vowels = [
            ("a", "あ", "ぁ,あ,か,が,さ,ざ,た,だ,な,は,ば,ぱ,ま,ゃ,や,ら,わ,ァ,ア,カ,ガ,サ,ザ,タ,ダ,ナ,ハ,バ,パ,マ,ャ,ヤ,ラ,ワ"),
            ("i", "い", "ぃ,い,き,ぎ,し,じ,ち,ぢ,に,ひ,び,ぴ,み,り,ゐ,ィ,イ,キ,ギ,シ,ジ,チ,ヂ,ニ,ヒ,ビ,ピ,ミ,リ,ヰ"),
            ("u", "う", "ぅ,う,く,ぐ,す,ず,つ,づ,ぬ,ふ,ぶ,ぷ,む,ゅ,ゆ,る,ゥ,ウ,ク,グ,ス,ズ,ツ,ヅ,ヌ,フ,ブ,プ,ム,ュ,ユ,ル,ヴ"),
            ("e", "え", "ぇ,え,け,げ,せ,ぜ,て,で,ね,へ,べ,ぺ,め,れ,ゑ,ェ,エ,ケ,ゲ,セ,ゼ,テ,デ,ネ,ヘ,ベ,ペ,メ,レ,ヱ"),
            ("o", "お", "ぉ,お,こ,ご,そ,ぞ,と,ど,の,ほ,ぼ,ぽ,も,ょ,よ,ろ,を,ォ,オ,コ,ゴ,ソ,ゾ,ト,ド,ノ,ホ,ボ,ポ,モ,ョ,ヨ,ロ,ヲ"),
            ("n", "ん", "ん"),
            ("N", "ン", "ン"),
        ]
        .into_iter()
        .map(|(lower, upper, phonemes)| {
            (
                lower.to_owned(),
                PresampVowel {
                    lower: lower.into(),
                    upper: upper.into(),
                    phonemes: phonemes.split(',').map(str::to_owned).collect(),
                    volume: 100,
                },
            )
        })
        .collect::<Vec<_>>();
        let consonants = [
            ("ch", "ch,ち,ちぇ,ちゃ,ちゅ,ちょ", true),
            ("gy", "gy,ぎ,ぎぇ,ぎゃ,ぎゅ,ぎょ", true),
            ("ts", "ts,つ,つぁ,つぃ,つぇ,つぉ", true),
            ("ty", "ty,てぃ,てぇ,てゃ,てゅ,てょ", true),
            ("py", "py,ぴ,ぴぇ,ぴゃ,ぴゅ,ぴょ", true),
            ("ry", "ry,り,りぇ,りゃ,りゅ,りょ", true),
            ("ny", "ny,に,にぇ,にゃ,にゅ,にょ", false),
            ("r", "r,ら,る,れ,ろ", true),
            ("hy", "hy,ひ,ひぇ,ひゃ,ひゅ,ひょ", false),
            ("dy", "dy,でぃ,でぇ,でゃ,でゅ,でょ", true),
            ("by", "by,び,びぇ,びゃ,びゅ,びょ", true),
            ("b", "b,ば,ぶ,べ,ぼ", true),
            ("d", "d,だ,で,ど,どぅ", true),
            ("g", "g,が,ぐ,げ,ご", true),
            ("f", "f,ふ,ふぁ,ふぃ,ふぇ,ふぉ", false),
            ("h", "h,は,へ,ほ", false),
            ("k", "k,か,く,け,こ", true),
            ("j", "j,じ,じぇ,じゃ,じゅ,じょ", false),
            ("m", "m,ま,む,め,も", false),
            ("n", "n,な,ぬ,ね,の", false),
            ("p", "p,ぱ,ぷ,ぺ,ぽ", true),
            ("s", "s,さ,す,すぃ,せ,そ", false),
            ("sh", "sh,し,しぇ,しゃ,しゅ,しょ", false),
            ("t", "t,た,て,と,とぅ", true),
            ("w", "w,うぃ,うぅ,うぇ,うぉ,わ,を", false),
            ("v", "v,ヴ,ヴぁ,ヴぃ,ヴぅ,ヴぇ,ヴぉ", false),
            ("y", "y,いぃ,いぇ,や,ゆ,よ,ゐ,ゑ", false),
            ("ky", "ky,き,きぇ,きゃ,きゅ,きょ", true),
            ("z", "z,ざ,ず,ずぃ,ぜ,ぞ", false),
            ("my", "my,み,みぇ,みゃ,みゅ,みょ", false),
        ]
        .into_iter()
        .map(|(consonant, phonemes, no_crossfade)| {
            (
                consonant.to_owned(),
                PresampConsonant {
                    consonant: consonant.into(),
                    phonemes: phonemes.split(',').map(str::to_owned).collect(),
                    no_crossfade,
                },
            )
        })
        .collect::<Vec<_>>();
        let pitches = (1..=7)
            .flat_map(|octave| {
                [
                    "C", "C#", "Db", "D", "D#", "Eb", "E", "F", "F#", "Gb", "G", "G#", "Ab", "A",
                    "A#", "Bb", "B",
                ]
                .into_iter()
                .map(move |pitch| {
                    let pitch = if octave > 1 && pitch == "Eb" {
                        "EB"
                    } else {
                        pitch
                    };
                    format!("{pitch}{octave}")
                })
            })
            .chain(["↑", "↓", "→", "←", "high", "low", "mid"].map(str::to_owned))
            .collect();
        Self {
            replacement_order: Vec::new(),
            vowel_order: vowels.iter().map(|(key, _)| key.clone()).collect(),
            consonant_order: consonants.iter().map(|(key, _)| key.clone()).collect(),
            vowels: vowels.into_iter().collect(),
            consonants: consonants.into_iter().collect(),
            priorities: "k ky g gy t ty d dy ch ts b by p py r ry"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            replacements: "N=ン a=あ ba=ば be=べ bi=び bo=ぼ bu=ぶ bya=びゃ bye=びぇ byi=び byo=びょ byu=びゅ
                cha=ちゃ che=ちぇ chi=ち cho=ちょ chu=ちゅ da=だ de=で dha=でゃ dhe=でぇ dhi=でぃ dho=でょ dhu=でゅ di=でぃ do=ど du=どぅ
                e=え fa=ふぁ fe=ふぇ fi=ふぃ fo=ふぉ fu=ふ fyu=ふゅ ga=が ge=げ gi=ぎ go=ご gu=ぐ gya=ぎゃ gye=ぎぇ gyi=ぎ gyo=ぎょ gyu=ぎゅ
                ha=は he=へ hi=ひ ho=ほ hu=ふ hya=ひゃ hye=ひぇ hyi=ひ hyo=ひょ hyu=ひゅ i=い ja=じゃ je=じぇ ji=じ jo=じょ ju=じゅ
                ka=か ke=け ki=き ko=こ ku=く kya=きゃ kye=きぇ kyi=き kyo=きょ kyu=きゅ ma=ま me=め mi=み mo=も mu=む mya=みゃ mye=みぇ myi=み myo=みょ myu=みゅ
                n=ん na=な ne=ね ni=に no=の nu=ぬ nya=にゃ nye=にぇ nyi=に nyo=にょ nyu=にゅ o=お pa=ぱ pe=ぺ pi=ぴ po=ぽ pu=ぷ pya=ぴゃ pye=ぴぇ pyi=ぴ pyo=ぴょ pyu=ぴゅ
                ra=ら re=れ ri=り ro=ろ ru=る rya=りゃ rye=りぇ ryi=り ryo=りょ ryu=りゅ sa=さ se=せ sha=しゃ she=しぇ shi=し sho=しょ shu=しゅ si=すぃ so=そ su=す
                ta=た te=て ti=てぃ to=と tsa=つぁ tse=つぇ tsi=つぃ tso=つぉ tsu=つ tu=とぅ tya=てゃ tye=てぇ tyi=てぃ tyo=てょ tyu=てゅ u=う
                va=ヴぁ ve=ヴぇ vi=ヴぃ vo=ヴぉ vu=ヴ vyu=ヴゅ wa=わ we=うぇ wi=うぃ wo=うぉ wu=うぅ ya=や ye=いぇ yi=い yo=よ yu=ゆ
                za=ざ ze=ぜ zi=ずぃ zo=ぞ zu=ず zya=じゃ zye=じぇ zyi=じ zyo=じょ zyu=じゅ を=お ぢ=じ づ=ず"
                .split_whitespace()
                .filter_map(|pair| pair.split_once('='))
                .map(|(from, to)| (from.to_owned(), to.to_owned()))
                .collect(),
            vc_pad: " ".into(),
            vcv_pad: " ".into(),
            suffix_order: vec!["%num%".into(), "%append%".into(), "%pitch%".into()],
            nums: "1 2 3 4 5 6 7 8 9 0"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            appends: "強 弱 暗 明 囁 叫 超 幼 甘 笑 瞭 憂 優 感 張 抗 泣叫 癖 元気 艶"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            pitches,
            alias_priority: "VCV CVVC CROSS_CV CV BEGINING_CV"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            alias_priority_append: "CVVC VCV CROSS_CV CV BEGINING_CV"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            alias_priority_pitch: "CVVC VCV CROSS_CV CV BEGINING_CV"
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            split: true,
            must_vc: false,
            consonant_flags: "p0".into(),
            vc_length_from_cv: true,
            add_ending: 1,
        }
    }
}

impl PresampConfig {
    fn parse(contents: &str) -> Self {
        let mut config = Self::default();
        let mut block = String::new();
        for line in contents.lines() {
            if line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                block = line.to_ascii_uppercase();
                match block.as_str() {
                    "[VOWEL]" => {
                        config.vowels.clear();
                        config.vowel_order.clear();
                    }
                    "[CONSONANT]" => {
                        config.consonants.clear();
                        config.consonant_order.clear();
                    }
                    "[PRIORITY]" => config.priorities.clear(),
                    "[REPLACE]" => {
                        config.replacements.clear();
                        config.replacement_order.clear();
                    }
                    "[PRE]" => {}
                    "[NUM]" => config.nums.clear(),
                    "[APPEND]" => config.appends.clear(),
                    "[PITCH]" => config.pitches.clear(),
                    "[ALIAS_PRIORITY]" => config.alias_priority.clear(),
                    "[ALIAS_PRIORITY_DIFAPPEND]" => config.alias_priority_append.clear(),
                    "[ALIAS_PRIORITY_DIFPITCH]" => config.alias_priority_pitch.clear(),
                    "[CFLAGS]" => config.consonant_flags.clear(),
                    _ => {}
                }
                continue;
            }
            match block.as_str() {
                "[VOWEL]" => {
                    let fields = line.split('=').collect::<Vec<_>>();
                    if fields.len() >= 3 {
                        if !config.vowels.contains_key(fields[0]) {
                            config.vowel_order.push(fields[0].into());
                        }
                        config.vowels.insert(
                            fields[0].into(),
                            PresampVowel {
                                lower: fields[0].into(),
                                upper: fields[1].into(),
                                phonemes: fields[2].split(',').map(str::to_owned).collect(),
                                volume: fields.get(3).and_then(|v| v.parse().ok()).unwrap_or(100),
                            },
                        );
                    }
                }
                "[CONSONANT]" => {
                    let fields = line.split('=').collect::<Vec<_>>();
                    if fields.len() >= 2 {
                        if !config.consonants.contains_key(fields[0]) {
                            config.consonant_order.push(fields[0].into());
                        }
                        config.consonants.insert(
                            fields[0].into(),
                            PresampConsonant {
                                consonant: fields[0].into(),
                                phonemes: fields[1].split(',').map(str::to_owned).collect(),
                                no_crossfade: fields.get(2) == Some(&"1"),
                            },
                        );
                    }
                }
                "[PRIORITY]" => config.priorities.extend(line.split(',').map(str::to_owned)),
                "[REPLACE]" => {
                    if let Some((from, to)) = line.split_once('=') {
                        if !config.replacements.contains_key(from) {
                            config.replacement_order.push(from.into());
                        }
                        config.replacements.insert(from.into(), to.into());
                    }
                }
                "[ALIAS]" => {
                    if let Some((name, value)) = line.split_once('=') {
                        match name.to_ascii_uppercase().as_str() {
                            "VCPAD" if !value.is_empty() => config.vc_pad = value.into(),
                            "VCVPAD" if !value.is_empty() => config.vcv_pad = value.into(),
                            _ => {}
                        }
                    }
                }
                "[VCPAD]" => {
                    if !line.is_empty() {
                        config.vc_pad = line.into();
                    }
                }
                "[PRE]" => {}
                "[NUM]" if !is_presamp_directive(line) => config.nums.push(line.into()),
                "[APPEND]" if !is_presamp_directive(line) => config.appends.push(line.into()),
                "[PITCH]" if !is_presamp_directive(line) => config.pitches.push(line.into()),
                "[ALIAS_PRIORITY]" => config.alias_priority.push(line.into()),
                "[ALIAS_PRIORITY_DIFAPPEND]" => config.alias_priority_append.push(line.into()),
                "[ALIAS_PRIORITY_DIFPITCH]" => config.alias_priority_pitch.push(line.into()),
                "[SU]" => {
                    let allowed = ["%num%", "%append%", "%pitch%"];
                    if allowed.iter().all(|token| line.contains(token)) {
                        let mut order = Vec::new();
                        let mut remaining = line;
                        while !remaining.is_empty() {
                            if let Some(token) =
                                allowed.iter().find(|token| remaining.starts_with(**token))
                            {
                                order.push((*token).to_owned());
                                remaining = &remaining[token.len()..];
                            } else {
                                order.clear();
                                break;
                            }
                        }
                        if !order.is_empty() {
                            config.suffix_order = order;
                        }
                    }
                }
                "[SPLIT]" => {
                    if line == "0" || line == "1" {
                        config.split = line == "1";
                    }
                }
                "[MUSTVC]" => {
                    if line == "0" || line == "1" {
                        config.must_vc = line == "1";
                    }
                }
                "[CFLAGS]" => config.consonant_flags = line.into(),
                "[VCLENGTH]" => {
                    if line == "0" || line == "1" {
                        config.vc_length_from_cv = line == "0";
                    }
                }
                "[ENDFLAG]" => {
                    if let Ok(value) = line.parse() {
                        config.add_ending = value;
                    }
                }
                _ => {}
            }
        }
        config
    }

    pub fn vowel_for(&self, phoneme: &str) -> Option<&PresampVowel> {
        self.vowel_order
            .iter()
            .rev()
            .filter_map(|key| self.vowels.get(key))
            .find(|vowel| vowel.phonemes.iter().any(|value| value == phoneme))
    }

    fn replace_lyric(&self, lyric: String) -> String {
        if self.replacement_order.is_empty() {
            return self.replacements.get(&lyric).cloned().unwrap_or(lyric);
        }
        self.replacement_order.iter().fold(lyric, |lyric, key| {
            if key == &lyric {
                self.replacements.get(key).cloned().unwrap_or(lyric)
            } else {
                lyric
            }
        })
    }

    pub fn consonant_for(&self, phoneme: &str) -> Option<&PresampConsonant> {
        self.consonant_order
            .iter()
            .filter_map(|key| self.consonants.get(key))
            .find(|consonant| {
                consonant.consonant == phoneme
                    || consonant.phonemes.iter().any(|value| value == phoneme)
            })
    }
}

fn is_presamp_directive(line: &str) -> bool {
    line.len() > 2 && line.starts_with('@') && line.ends_with('@')
}

impl VoicebankInfo {
    pub fn display_name(&self) -> &str {
        static LOCALE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        self.name_for_locale(LOCALE.get_or_init(|| {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .filter_map(|key| std::env::var(key).ok())
                .find(|value| !value.is_empty())
                .unwrap_or_default()
        }))
    }

    pub fn name_for_locale(&self, locale: &str) -> &str {
        let locale = normalize_locale(locale);
        let language = locale.split('-').next().unwrap_or_default();
        self.localized_names
            .iter()
            .filter(|(_, name)| !name.trim().is_empty())
            .filter_map(|(key, name)| {
                let tag = normalize_locale(key);
                let base = tag.split('-').next()?;
                let rank = if tag == locale {
                    0
                } else if tag == language {
                    1
                } else if base == language {
                    2
                } else if tag == "en-us" {
                    3
                } else if tag == "en" {
                    4
                } else if base == "en" {
                    5
                } else {
                    return None;
                };
                Some((rank, tag, name.as_str()))
            })
            .min()
            .map_or(&self.name, |(_, _, name)| name)
    }
}

fn normalize_locale(locale: &str) -> String {
    locale
        .trim()
        .split(['.', '@'])
        .next()
        .unwrap_or_default()
        .replace('_', "-")
        .to_ascii_lowercase()
}

#[derive(Clone, Debug, Default)]
struct Subbank {
    color: String,
    prefix: String,
    suffix: String,
    tones: Vec<i32>,
}

fn tone(text: &str) -> Option<i32> {
    let text = text.trim();
    let mut chars = text.chars();
    let key = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut octave = chars.as_str();
    let accidental = match octave.chars().next() {
        Some('#' | '♯') => 1,
        Some('b' | '♭') => -1,
        _ => 0,
    };
    if accidental != 0 {
        chars.next();
        octave = chars.as_str();
    }
    let value = (octave.parse::<i8>().ok()? as i32 + 1) * 12 + key + accidental;
    (0..132).contains(&value).then_some(value)
}

fn tone_range(range: &str) -> Option<std::ops::RangeInclusive<i32>> {
    if let Some(single) = tone(range) {
        return Some(single..=single);
    }
    for (i, _) in range.match_indices('-') {
        if let (Some(start), Some(end)) = (tone(&range[..i]), tone(&range[i + 1..])) {
            return Some(start..=end);
        }
    }
    None
}

fn load_prefix_map(
    path: &Path,
    color: &str,
    subbanks: &mut Vec<Subbank>,
) -> Result<(), InstallError> {
    let contents = read_voicebank_text(path)?;
    for line in contents.lines() {
        let mut fields = line.split('\t');
        let (Some(tone), Some(prefix), Some(suffix)) =
            (fields.next().and_then(tone), fields.next(), fields.next())
        else {
            continue;
        };
        let suffix = format!("{color}{suffix}");
        if let Some(existing) = subbanks
            .iter_mut()
            .find(|bank| bank.color == color && bank.prefix == prefix && bank.suffix == suffix)
        {
            if !existing.tones.contains(&tone) {
                existing.tones.push(tone);
            }
        } else {
            subbanks.push(Subbank {
                color: color.to_owned(),
                prefix: prefix.to_owned(),
                suffix,
                tones: vec![tone],
            });
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Voicebank {
    pub root: PathBuf,
    pub info: VoicebankInfo,
    pub samples: Vec<OtoSample>,
    aliases: HashMap<String, usize>,
    presamp_cache: Arc<Mutex<Option<PresampCache>>>,
}

/// Per-render cache for UTAU alias resolution and decoded voice samples.
#[derive(Default)]
pub struct VoiceSampleCache {
    samples: HashMap<(String, i32, String), Result<Option<Arc<VoiceSample>>, String>>,
}

impl VoiceSampleCache {
    pub fn load(
        &mut self,
        bank: &Voicebank,
        alias: &str,
        tone: i32,
        color: &str,
    ) -> Result<Option<Arc<VoiceSample>>, String> {
        let key = (alias.to_owned(), tone, color.to_owned());
        self.samples
            .entry(key)
            .or_insert_with(|| {
                bank.mapped_oto(alias, tone, color)
                    .map(|oto| bank.decode(oto).map(Arc::new))
                    .transpose()
                    .map_err(|error| error.to_string())
            })
            .clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PresampStamp {
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

#[derive(Debug)]
struct PresampCache {
    checked_at: Instant,
    stamp: Option<PresampStamp>,
    config: Arc<PresampConfig>,
}

#[derive(Clone, Debug)]
pub struct VoiceSample {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub source_path: PathBuf,
    pub offset_ms: f64,
    pub cutoff_ms: f64,
    pub consonant_ms: f64,
    pub preutter_ms: f64,
    pub overlap_ms: f64,
}

impl VoiceSample {
    pub fn region(&self) -> std::ops::Range<usize> {
        let frame = |ms: f64| (ms * self.sample_rate as f64 / 1000.).round() as usize;
        let start = frame(self.offset_ms).min(self.samples.len());
        let end = if self.cutoff_ms < 0. {
            frame(self.offset_ms - self.cutoff_ms).min(self.samples.len())
        } else {
            self.samples.len().saturating_sub(frame(self.cutoff_ms))
        };
        start..end.max(start)
    }
    pub fn stretch(velocity: i32) -> f64 {
        2f64.powf(1. - velocity.clamp(0, 200) as f64 * 0.01)
    }
}

/// Timing values required by UTAU's adjacent-phoneme overlap policy.
/// Project ticks and tempo mapping stay in the editor; these values are in ms.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhoneOverlapTiming {
    pub start_ms: f64,
    pub duration_ms: f64,
    pub preutter_ms: f64,
    pub overlap_ms: f64,
    pub tail_intrude_ms: f64,
    pub tail_overlap_ms: f64,
    pub overlapped: bool,
}

/// Apply UTAU's preutterance/overlap limits to adjacent phoneme groups.
pub fn apply_phone_overlap(
    previous: &mut PhoneOverlapTiming,
    current: &mut PhoneOverlapTiming,
    preutter_delta_ms: f64,
    overlap_delta_ms: f64,
) {
    let gap_ms = current.start_ms - (previous.start_ms + previous.duration_ms);
    let previous_duration = previous.duration_ms;
    let mut auto_preutter = current.preutter_ms;
    let mut auto_overlap = current.overlap_ms;
    let mut max_preutter = auto_preutter;
    let adjacent = gap_ms <= 0.;
    if adjacent {
        if auto_overlap > 0. && auto_preutter - auto_overlap > previous_duration * 0.5 {
            max_preutter = previous_duration * 0.5 / (auto_preutter - auto_overlap) * auto_preutter;
        }
        max_preutter = max_preutter.min(previous_duration);
        if previous.preutter_ms < 5. {
            max_preutter = max_preutter.min(previous_duration + previous.preutter_ms - 5.);
        }
    } else if gap_ms < auto_preutter {
        max_preutter = gap_ms;
    }
    if auto_preutter > max_preutter {
        let ratio = if auto_preutter > 0. {
            max_preutter / auto_preutter
        } else {
            0.
        };
        auto_preutter = max_preutter;
        auto_overlap *= ratio;
    }
    if auto_overlap < 0. {
        auto_overlap = auto_overlap.max(0_f64.min(35. - previous_duration + auto_preutter));
    }
    let preutter = (auto_preutter + preutter_delta_ms).max(0.);
    let mut overlap = auto_overlap + overlap_delta_ms;
    if previous_duration - preutter < 5. {
        overlap = overlap.max(5. - (previous_duration - preutter));
    }
    current.preutter_ms = preutter;
    current.overlap_ms = overlap;
    current.overlapped = adjacent && overlap > 0.;
    previous.tail_intrude_ms = if adjacent {
        preutter.max(preutter - overlap)
    } else {
        0.
    };
    previous.tail_overlap_ms = if adjacent { overlap.max(0.) } else { 0. };
}

/// Apply the UTAU expression deltas to the first phoneme in a phrase.
pub fn apply_initial_phone_timing(
    preutter_ms: f64,
    overlap_ms: f64,
    preutter_delta_ms: f64,
    overlap_delta_ms: f64,
) -> (f64, f64) {
    (
        (preutter_ms + preutter_delta_ms).max(0.),
        overlap_ms + overlap_delta_ms,
    )
}

#[derive(Debug)]
pub struct InstallError(pub String);

impl std::fmt::Display for InstallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for InstallError {}

/// Safely unpacks a voicebank archive into an empty directory, then indexes its metadata and oto.ini files.
pub fn install_zip(archive_path: &Path, destination: &Path) -> Result<Voicebank, InstallError> {
    install_zip_with_progress(archive_path, destination, |_, _, _| {})
}

/// Installs a ZIP under utau-<display name>, returning an existing
/// installation when a bank with the same metadata name is already present.
pub fn install_zip_named(
    archive_path: &Path,
    banks_directory: &Path,
    mut progress: impl FnMut(usize, usize, &'static str),
) -> Result<(Voicebank, bool), InstallError> {
    fs::create_dir_all(banks_directory).map_err(io_error)?;
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staging = banks_directory.join(format!(".bank-import-{}-{nonce}", std::process::id()));
    let mut bank = install_zip_with_progress(archive_path, &staging, |done, total, stage| {
        progress(done, total, stage)
    })?;

    let display_name = bank.info.display_name().trim();
    let name = safe_voicebank_folder_name(display_name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Voicebank".into());
    let folder_name = format!("utau-{name}");
    let duplicate = fs::read_dir(banks_directory)
        .map_err(io_error)?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter(|entry| !entry.path().join("voice.nofs").is_file())
        .filter_map(|entry| load_installed_voicebank(&entry.path()).ok())
        .find(|existing| {
            existing.info.name.trim().eq_ignore_ascii_case(display_name)
                || existing
                    .info
                    .display_name()
                    .trim()
                    .eq_ignore_ascii_case(display_name)
        });
    if let Some(existing) = duplicate {
        fs::remove_dir_all(&staging).map_err(io_error)?;
        return Ok((existing, true));
    }

    let mut destination = banks_directory.join(&folder_name);
    let mut suffix = 2;
    while destination.exists() {
        destination = banks_directory.join(format!("{folder_name} ({suffix})"));
        suffix += 1;
    }
    fs::rename(&staging, &destination).map_err(io_error)?;
    let relative = bank
        .root
        .strip_prefix(&staging)
        .map_err(|error| InstallError(error.to_string()))?;
    bank.root = destination.join(relative);
    Ok((bank, false))
}

fn safe_voicebank_folder_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

pub fn install_zip_with_progress(
    archive_path: &Path,
    destination: &Path,
    mut progress: impl FnMut(usize, usize, &'static str),
) -> Result<Voicebank, InstallError> {
    if destination.exists() {
        return Err(InstallError(format!(
            "Destination already exists: {}",
            destination.display()
        )));
    }
    let parent = destination
        .parent()
        .ok_or_else(|| InstallError("Destination has no parent directory".into()))?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let staging = destination.with_file_name(format!(".voicebank-install-{}", std::process::id()));
    if staging.exists() {
        return Err(InstallError(format!(
            "Install staging path already exists: {}",
            staging.display()
        )));
    }
    fs::create_dir(&staging).map_err(io_error)?;
    let result = extract_archive(archive_path, &staging, &mut progress)
        .and_then(|()| {
            progress(0, 0, "Indexing samples and voicebank metadata");
            locate_voicebank_root(&staging)
        })
        .and_then(|bank_root| load_voicebank(bank_root));
    match result {
        Ok(mut voicebank) => {
            fs::rename(&staging, destination).map_err(io_error)?;
            let relative = voicebank
                .root
                .strip_prefix(&staging)
                .map_err(|error| InstallError(error.to_string()))?;
            voicebank.root = destination.join(relative);
            Ok(voicebank)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

fn voicebank_stamp(root: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    fn visit(path: &Path, hasher: &mut impl Hasher, depth: usize) {
        if depth > 8 {
            return;
        }
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        let mut entries = entries.flatten().collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            name.hash(hasher);
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            file_type.is_dir().hash(hasher);
            if file_type.is_dir() {
                visit(&entry.path(), hasher, depth + 1);
                continue;
            }
            let path = entry.path();
            let relevant = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "ini" | "txt" | "yaml" | "yml" | "map"
                    )
                });
            if relevant && let Ok(meta) = entry.metadata() {
                meta.len().hash(hasher);
                meta.modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|time| time.as_nanos())
                    .hash(hasher);
            }
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    visit(root, &mut hasher, 0);
    hasher.finish()
}

type CachedBank = (u64, Result<Arc<Voicebank>, String>);

#[derive(Default)]
struct VoicebankCacheState {
    entries: HashMap<PathBuf, CachedBank>,
    order: VecDeque<PathBuf>,
}

/// Optional snapshot cache for UTAU voicebanks.
///
/// A cache created with [`VoicebankCache::new`] validates each bank root once
/// and then reuses the snapshot for the lifetime of an export/render session.
/// Use [`VoicebankCache::global`] when each call should revalidate the bank
/// metadata stamp.
pub struct VoicebankCache {
    state: Mutex<VoicebankCacheState>,
    revalidate: bool,
}

impl Default for VoicebankCache {
    fn default() -> Self {
        Self::new()
    }
}

impl VoicebankCache {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(VoicebankCacheState::default()),
            revalidate: false,
        }
    }

    fn revalidating() -> Self {
        Self {
            state: Mutex::new(VoicebankCacheState::default()),
            revalidate: true,
        }
    }

    pub fn load(&self, root: &Path) -> Result<Arc<Voicebank>, String> {
        if !self.revalidate {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "UTAU voicebank cache is unavailable".to_owned())?;
            if let Some((_stamp, bank)) = state.entries.get(root) {
                let bank = bank.clone();
                state.order.retain(|path| path != root);
                state.order.push_back(root.to_path_buf());
                return bank;
            }
            drop(state);
        }
        let stamp = voicebank_stamp(root);
        if self.revalidate {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "UTAU voicebank cache is unavailable".to_owned())?;
            if let Some((cached_stamp, bank)) = state.entries.get(root)
                && *cached_stamp == stamp
            {
                let bank = bank.clone();
                state.order.retain(|path| path != root);
                state.order.push_back(root.to_path_buf());
                return bank;
            }
            state.entries.remove(root);
            state.order.retain(|path| path != root);
        }
        let loaded = load_installed_voicebank(root)
            .map(Arc::new)
            .map_err(|error| error.to_string());
        let mut state = self
            .state
            .lock()
            .map_err(|_| "UTAU voicebank cache is unavailable".to_owned())?;
        if self.revalidate
            && let Some((cached_stamp, bank)) = state.entries.get(root)
            && *cached_stamp == stamp
        {
            let bank = bank.clone();
            state.order.retain(|path| path != root);
            state.order.push_back(root.to_path_buf());
            return bank;
        }
        state
            .entries
            .insert(root.to_path_buf(), (stamp, loaded.clone()));
        state.order.retain(|path| path != root);
        state.order.push_back(root.to_path_buf());
        while state.entries.len() > 64 {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            state.entries.remove(&oldest);
        }
        loaded
    }

    fn global() -> &'static VoicebankCache {
        static CACHE: OnceLock<VoicebankCache> = OnceLock::new();
        CACHE.get_or_init(VoicebankCache::revalidating)
    }
}

/// Load a voicebank through the process-wide revalidating cache.
pub fn load_installed_voicebank_cached(root: &Path) -> Result<Arc<Voicebank>, String> {
    VoicebankCache::global().load(root)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SampleCacheKey {
    root: PathBuf,
    wav: PathBuf,
    wav_len: u64,
    wav_modified_nanos: u128,
    offset_bits: u64,
    cutoff_bits: u64,
    consonant_bits: u64,
    preutter_bits: u64,
    overlap_bits: u64,
}

#[derive(Default)]
struct SampleCacheState {
    entries: HashMap<SampleCacheKey, Option<Arc<VoiceSample>>>,
    order: VecDeque<SampleCacheKey>,
    bytes: usize,
}

const SAMPLE_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;
const SAMPLE_CACHE_MAX_ENTRIES: usize = 4096;

fn sample_cache() -> &'static Mutex<SampleCacheState> {
    static CACHE: OnceLock<Mutex<SampleCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SampleCacheState::default()))
}

/// Load a decoded sample through the engine-owned bounded LRU cache.
pub fn cached_voice_sample(
    bank: &Voicebank,
    alias: &str,
    tone: i32,
    color: &str,
) -> Result<Option<Arc<VoiceSample>>, String> {
    let Some(oto) = bank.mapped_oto(alias, tone, color) else {
        return Ok(None);
    };
    let wav_path = bank.root.join(&oto.wav);
    let metadata = fs::metadata(&wav_path).ok();
    let key = SampleCacheKey {
        root: bank.root.clone(),
        wav: oto.wav.clone(),
        wav_len: metadata.as_ref().map_or(0, |meta| meta.len()),
        wav_modified_nanos: metadata
            .as_ref()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_nanos()),
        offset_bits: oto.offset_ms.to_bits(),
        cutoff_bits: oto.cutoff_ms.to_bits(),
        consonant_bits: oto.consonant_ms.to_bits(),
        preutter_bits: oto.preutter_ms.to_bits(),
        overlap_bits: oto.overlap_ms.to_bits(),
    };
    {
        let mut cache = sample_cache()
            .lock()
            .map_err(|_| "UTAU sample cache is unavailable".to_owned())?;
        if let Some(sample) = cache.entries.get(&key).cloned() {
            cache.order.retain(|entry| entry != &key);
            cache.order.push_back(key);
            return Ok(sample);
        }
    }
    let decoded = bank
        .decode(oto)
        .map(Arc::new)
        .map_err(|error| error.to_string())?;
    let bytes = decoded.samples.len() * std::mem::size_of::<f32>();
    let mut cache = sample_cache()
        .lock()
        .map_err(|_| "UTAU sample cache is unavailable".to_owned())?;
    if let Some(existing) = cache.entries.get(&key).cloned() {
        cache.order.retain(|entry| entry != &key);
        cache.order.push_back(key);
        return Ok(existing);
    }
    if bytes > SAMPLE_CACHE_MAX_BYTES {
        return Ok(Some(decoded));
    }
    cache.bytes = cache.bytes.saturating_add(bytes);
    cache
        .entries
        .insert(key.clone(), Some(Arc::clone(&decoded)));
    cache.order.push_back(key);
    while cache.bytes > SAMPLE_CACHE_MAX_BYTES || cache.entries.len() > SAMPLE_CACHE_MAX_ENTRIES {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        if let Some(Some(previous)) = cache.entries.remove(&oldest) {
            cache.bytes = cache
                .bytes
                .saturating_sub(previous.samples.len() * std::mem::size_of::<f32>());
        }
    }
    Ok(Some(decoded))
}

pub fn load_installed_voicebank(root: &Path) -> Result<Voicebank, InstallError> {
    let bank_root = locate_voicebank_root(root)?;
    load_voicebank(bank_root)
}

/// Discover installed UTAU voicebanks directly under an application bank
/// directory. The engine owns the on-disk layout rules; callers own progress
/// presentation and the resulting catalog lifecycle.
fn contains_v7_package(root: &Path) -> bool {
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(directory) = stack.pop() {
        visited += 1;
        if visited > 128 {
            return false;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            } else if entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".vmanifest")
            {
                return true;
            }
        }
    }
    false
}

fn contains_v6_package(root: &Path) -> bool {
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(directory) = stack.pop() {
        if directory.join("v6.yaml").is_file() || directory.join("bank.json").is_file() {
            return true;
        }
        visited += 1;
        if visited > 128 {
            return false;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    false
}

pub fn scan_installed_voicebanks(
    root: &Path,
    mut progress: impl FnMut(usize, usize, &'static str),
) -> (Vec<Voicebank>, Vec<String>) {
    let Ok(entries) = fs::read_dir(root) else {
        return (Vec::new(), Vec::new());
    };
    let entries = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let lower = name.to_ascii_lowercase();
            let path = entry.path();
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && !name.starts_with('.')
                && !lower.starts_with("synthv-")
                && !lower.starts_with("v6-")
                && !lower.starts_with("v7-")
                && !path.join("voice.nofs").is_file()
                && !contains_v6_package(&path)
                && !contains_v7_package(&path)
        })
        .collect::<Vec<_>>();

    let mut banks = Vec::new();
    let mut warnings = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        progress(index, entries.len(), "Indexing voicebanks");
        match load_installed_voicebank(&entry.path()) {
            Ok(bank) => banks.push(bank),
            Err(error) => warnings.push(error.to_string()),
        }
    }
    (banks, warnings)
}

pub fn scan_voice_choices(
    root: &Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> Result<freeloid_engine_api::VoiceProviderScan, String> {
    let (banks, warnings) = scan_installed_voicebanks(root, |completed, total, stage| {
        progress(freeloid_engine_api::VoiceProviderProgress {
            completed,
            total,
            stage: stage.into(),
        });
    });
    let voices = banks
        .into_iter()
        .map(|bank| {
            let artwork_path = bank.info.image.as_ref().map(|path| {
                if path.is_absolute() {
                    path.clone()
                } else {
                    bank.root.join(path)
                }
            });
            freeloid_engine_api::VoiceChoice {
                engine_id: "utau".into(),
                name: bank.info.name.clone(),
                root_path: bank.root.clone(),
                voice_path: bank.root.clone(),
                subtitle: bank.info.display_name().into(),
                artwork_path,
                default_phonemizer: bank.info.default_phonemizer.clone(),
            }
        })
        .collect();
    Ok(freeloid_engine_api::VoiceProviderScan { voices, warnings })
}

pub fn install_voice_choice(
    archive: &Path,
    banks_directory: &Path,
    progress: &mut freeloid_engine_api::VoiceProviderProgressCallback,
) -> Result<freeloid_engine_api::VoiceProviderInstall, String> {
    let (bank, already_installed) =
        install_zip_named(archive, banks_directory, |completed, total, stage| {
            progress(freeloid_engine_api::VoiceProviderProgress {
                completed,
                total,
                stage: stage.into(),
            });
        })
        .map_err(|error| error.to_string())?;
    progress(freeloid_engine_api::VoiceProviderProgress {
        completed: 1,
        total: 1,
        stage: if already_installed {
            "Voicebank already installed".into()
        } else {
            "Voicebank installed".into()
        },
    });
    let artwork_path = bank.info.image.as_ref().map(|path| {
        if path.is_absolute() {
            path.clone()
        } else {
            bank.root.join(path)
        }
    });
    Ok(freeloid_engine_api::VoiceProviderInstall {
        voice: freeloid_engine_api::VoiceChoice {
            engine_id: "utau".into(),
            name: bank.info.name.clone(),
            root_path: bank.root.clone(),
            voice_path: bank.root.clone(),
            subtitle: bank.info.display_name().into(),
            artwork_path,
            default_phonemizer: bank.info.default_phonemizer.clone(),
        },
        already_installed,
    })
}

pub fn load_alias_sample(root: &Path, alias: &str) -> Result<Option<VoiceSample>, InstallError> {
    let bank = load_installed_voicebank(root)?;
    bank.resolve(alias, 60, "")
        .map(|oto| bank.decode(oto))
        .transpose()
}

/// Resolve the first supported vowel alias used for UTAU keyboard preview.
/// Alias ordering is intentional: it preserves the existing editor preview
/// preference while keeping voicebank mapping rules in the engine crate.
pub fn resolve_keyboard_preview_vowel<'a>(
    bank: &'a Voicebank,
    tone: i32,
    color: &str,
) -> Option<&'a OtoSample> {
    ["a", "あ", "ア", "ah", "aa", "- あ", "- a", "- ア"]
        .into_iter()
        .find_map(|alias| bank.resolve(alias, tone, color))
}

/// Render the fixed one-note phrase used by the keyboard preview.
///
/// The editor supplies only neutral voice-selection data. Voicebank lookup,
/// sample decoding, WORLD phrase construction, and preutterance trimming all
/// remain owned by the UTAU engine.
pub fn render_keyboard_preview(
    request: &freeloid_engine_api::KeyboardPreviewRequest,
) -> Result<freeloid_engine_api::KeyboardReference, String> {
    const SAMPLE_RATE: usize = 44_100;
    const NOTE_DURATION_MS: f64 = 1_000.;
    const HOP: usize = 441;

    let bank =
        load_installed_voicebank(&request.voicebank_path).map_err(|error| error.to_string())?;
    let color = request.voice_color.as_deref().unwrap_or("");
    let oto = resolve_keyboard_preview_vowel(&bank, request.tone, color)
        .ok_or_else(|| "Voicebank has no ‘a’ vowel for keyboard preview".to_owned())?;
    let sample = Arc::new(bank.decode(oto).map_err(|error| error.to_string())?);
    let preutter_ms = sample.preutter_ms;
    let fade_in_ms = 5.;
    let fade_out_ms = 35.;
    let p0_ms = -preutter_ms;
    let p1_ms = p0_ms + fade_in_ms;
    let p2_ms = p1_ms.max(0.);
    let p4_ms = NOTE_DURATION_MS;
    let p3_ms = p2_ms.max(p4_ms - fade_out_ms);
    let segment = worldline::PhraseSegment {
        sample,
        velocity: 100,
        volume: 100.,
        direct: false,
        flags: Vec::new(),
        offset_ms: oto.offset_ms,
        cutoff_ms: oto.cutoff_ms,
        consonant_ms: oto.consonant_ms,
        duration_ms: ((NOTE_DURATION_MS + preutter_ms) / 50. + 0.5).ceil() * 50.,
        position_ms: 0.,
        skip_ms: 0.,
        length_ms: p4_ms + preutter_ms,
        fade_in_ms: p1_ms - p0_ms,
        fade_out_ms: p4_ms - p3_ms,
    };
    let phrase_length_ms = segment.length_ms;
    let phrase_frames =
        (phrase_length_ms / (HOP as f64 * 1000. / SAMPLE_RATE as f64)).ceil() as usize;
    let frequency = 440. * 2_f64.powf((request.tone as f64 - 69.) / 12.);
    let f0 = vec![frequency; phrase_frames];
    let neutral = vec![0.5; phrase_frames];
    let voicing = vec![1.; phrase_frames];
    let samples = worldline::resample_phrase(
        &[segment],
        worldline::PhraseCurves {
            f0: &f0,
            gender: &neutral,
            tension: &neutral,
            breathiness: &neutral,
            voicing: &voicing,
        },
        phrase_length_ms,
        HOP,
        SAMPLE_RATE,
    )?;
    let trim = (preutter_ms * SAMPLE_RATE as f64 / 1000.).trunc().max(0.) as usize;
    let center_pan_gain = std::f32::consts::FRAC_1_SQRT_2;
    let samples: Vec<f32> = samples
        .into_iter()
        .skip(trim)
        .map(|sample| sample * center_pan_gain)
        .collect();
    if samples.is_empty() {
        return Err("Voicebank produced no keyboard preview audio".into());
    }
    Ok(freeloid_engine_api::KeyboardReference {
        samples,
        sample_rate: SAMPLE_RATE as u32,
    })
}

impl Voicebank {
    /// Match a saved singer identity against this bank's canonical names or
    /// editor-resolved path relative to the installed-bank root.
    pub fn matches_identity(&self, identity: &str, relative_path: Option<&str>) -> bool {
        relative_path == Some(identity)
            || self.info.name.eq_ignore_ascii_case(identity)
            || self.info.display_name().eq_ignore_ascii_case(identity)
    }

    pub fn current_presamp(&self) -> Arc<PresampConfig> {
        if self.root.as_os_str().is_empty() {
            return Arc::new(self.info.presamp.clone());
        }
        let mut cache = self
            .presamp_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(cached) = cache.as_ref()
            && cached.checked_at.elapsed() < Duration::from_millis(200)
        {
            return Arc::clone(&cached.config);
        }
        let fallback = cache
            .as_ref()
            .map(|cached| Arc::clone(&cached.config))
            .unwrap_or_else(|| Arc::new(self.info.presamp.clone()));
        let stamp = (|| -> std::io::Result<Option<PresampStamp>> {
            let Some(relative) = bank_file(&self.root, "presamp.ini") else {
                // Distinguish a removed file from an inaccessible bank directory.
                fs::read_dir(&self.root)?;
                return Ok(None);
            };
            let path = self.root.join(relative);
            let metadata = fs::metadata(&path)?;
            Ok(Some(PresampStamp {
                path,
                modified: metadata.modified()?,
                len: metadata.len(),
            }))
        })();
        let Ok(stamp) = stamp else {
            return fallback;
        };
        if let Some(cached) = cache.as_mut()
            && cached.stamp == stamp
        {
            cached.checked_at = Instant::now();
            return Arc::clone(&cached.config);
        }
        let config = match &stamp {
            Some(stamp) => match read_voicebank_text(&stamp.path) {
                Ok(contents) => Arc::new(PresampConfig::parse(&contents)),
                Err(_) => return fallback,
            },
            None => Arc::new(PresampConfig::default()),
        };
        *cache = Some(PresampCache {
            checked_at: Instant::now(),
            stamp,
            config: Arc::clone(&config),
        });
        config
    }

    pub fn mapped_oto(&self, alias: &str, tone: i32, color: &str) -> Option<&OtoSample> {
        self.mapped(alias, tone, color)
            .or_else(|| self.mapped(alias, tone, ""))
            .or_else(|| self.aliases.get(alias).map(|&i| &self.samples[i]))
    }

    pub fn exact_oto(&self, alias: &str) -> Option<&OtoSample> {
        self.aliases.get(alias).map(|&i| &self.samples[i])
    }

    pub fn is_color_match(&self, alias: &str, color: &str) -> bool {
        if color.is_empty() {
            return true;
        }
        self.info.subbanks.iter().any(|sub| {
            sub.color == color && alias.starts_with(&sub.prefix) && alias.ends_with(&sub.suffix)
        })
    }

    fn mapped(&self, alias: &str, tone: i32, color: &str) -> Option<&OtoSample> {
        let sub = self
            .info
            .subbanks
            .iter()
            .find(|s| s.color == color && (s.tones.is_empty() || s.tones.contains(&tone)))?;
        self.aliases
            .get(&format!("{}{alias}{}", sub.prefix, sub.suffix))
            .map(|i| &self.samples[*i])
    }
    pub fn resolve(&self, lyric: &str, tone: i32, color: &str) -> Option<&OtoSample> {
        let raw = lyric.trim();
        if let Some(exact) = raw.strip_prefix('?') {
            return self.aliases.get(exact).map(|i| &self.samples[*i]);
        }
        let alias = raw
            .split_once('[')
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(hint, _)| hint.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(raw);
        let find = |name: &str| {
            self.mapped(name, tone, color)
                .or_else(|| self.mapped(name, tone, ""))
                .or_else(|| self.aliases.get(name).map(|i| &self.samples[*i]))
        };
        find(alias)
            .or_else(|| romaji_alias(alias).and_then(|kana| find(&kana)))
            .or_else(|| {
                self.samples
                    .iter()
                    .find(|s| s.alias.eq_ignore_ascii_case(alias))
            })
    }
    pub fn decode(&self, oto: &OtoSample) -> Result<VoiceSample, InstallError> {
        let path = self.root.join(&oto.wav);
        let mut reader = hound::WavReader::open(&path)
            .map_err(|error| InstallError(format!("{}: {error}", path.display())))?;
        let spec = reader.spec();
        let channels = usize::from(spec.channels).max(1);
        let decoded: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => reader
                .samples::<f32>()
                .map(|sample| sample.map_err(|error| InstallError(error.to_string())))
                .collect::<Result<_, _>>()?,
            hound::SampleFormat::Int => {
                let scale = (1_i64 << spec.bits_per_sample.saturating_sub(1).min(31)) as f32;
                reader
                    .samples::<i32>()
                    .map(|sample| {
                        sample
                            .map(|value| value as f32 / scale)
                            .map_err(|error| InstallError(error.to_string()))
                    })
                    .collect::<Result<_, _>>()?
            }
        };
        let samples = decoded
            .chunks(channels)
            .map(|frame| frame.iter().copied().sum::<f32>() / frame.len().max(1) as f32)
            .collect();
        Ok(VoiceSample {
            samples,
            sample_rate: spec.sample_rate,
            source_path: path,
            offset_ms: oto.offset_ms,
            cutoff_ms: oto.cutoff_ms,
            consonant_ms: oto.consonant_ms,
            preutter_ms: oto.preutter_ms,
            overlap_ms: oto.overlap_ms,
        })
    }
}

fn romaji_alias(alias: &str) -> Option<String> {
    let token = alias.trim().to_ascii_lowercase();
    if token.is_empty() || !token.is_ascii() {
        return None;
    }
    let syllables = [
        ("kya", "きゃ"),
        ("kyu", "きゅ"),
        ("kyo", "きょ"),
        ("sha", "しゃ"),
        ("shu", "しゅ"),
        ("sho", "しょ"),
        ("cha", "ちゃ"),
        ("chu", "ちゅ"),
        ("cho", "ちょ"),
        ("nya", "にゃ"),
        ("nyu", "にゅ"),
        ("nyo", "にょ"),
        ("hya", "ひゃ"),
        ("hyu", "ひゅ"),
        ("hyo", "ひょ"),
        ("mya", "みゃ"),
        ("myu", "みゅ"),
        ("myo", "みょ"),
        ("rya", "りゃ"),
        ("ryu", "りゅ"),
        ("ryo", "りょ"),
        ("gya", "ぎゃ"),
        ("gyu", "ぎゅ"),
        ("gyo", "ぎょ"),
        ("ja", "じゃ"),
        ("ju", "じゅ"),
        ("jo", "じょ"),
        ("bya", "びゃ"),
        ("byu", "びゅ"),
        ("byo", "びょ"),
        ("pya", "ぴゃ"),
        ("pyu", "ぴゅ"),
        ("pyo", "ぴょ"),
        ("tsu", "つ"),
        ("shi", "し"),
        ("chi", "ち"),
        ("fu", "ふ"),
        ("ka", "か"),
        ("ki", "き"),
        ("ku", "く"),
        ("ke", "け"),
        ("ko", "こ"),
        ("sa", "さ"),
        ("si", "し"),
        ("su", "す"),
        ("se", "せ"),
        ("so", "そ"),
        ("ta", "た"),
        ("ti", "ち"),
        ("tu", "つ"),
        ("te", "て"),
        ("to", "と"),
        ("na", "な"),
        ("ni", "に"),
        ("nu", "ぬ"),
        ("ne", "ね"),
        ("no", "の"),
        ("ha", "は"),
        ("hi", "ひ"),
        ("he", "へ"),
        ("ho", "ほ"),
        ("ma", "ま"),
        ("mi", "み"),
        ("mu", "む"),
        ("me", "め"),
        ("mo", "も"),
        ("ya", "や"),
        ("yu", "ゆ"),
        ("yo", "よ"),
        ("ra", "ら"),
        ("ri", "り"),
        ("ru", "る"),
        ("re", "れ"),
        ("ro", "ろ"),
        ("wa", "わ"),
        ("wo", "を"),
        ("ga", "が"),
        ("gi", "ぎ"),
        ("gu", "ぐ"),
        ("ge", "げ"),
        ("go", "ご"),
        ("za", "ざ"),
        ("zi", "じ"),
        ("zu", "ず"),
        ("ze", "ぜ"),
        ("zo", "ぞ"),
        ("da", "だ"),
        ("di", "ぢ"),
        ("du", "づ"),
        ("de", "で"),
        ("do", "ど"),
        ("ba", "ば"),
        ("bi", "び"),
        ("bu", "ぶ"),
        ("be", "べ"),
        ("bo", "ぼ"),
        ("pa", "ぱ"),
        ("pi", "ぴ"),
        ("pu", "ぷ"),
        ("pe", "ぺ"),
        ("po", "ぽ"),
        ("a", "あ"),
        ("i", "い"),
        ("u", "う"),
        ("e", "え"),
        ("o", "お"),
    ];
    syllables
        .iter()
        .find(|(romaji, _)| *romaji == token)
        .map(|(_, kana)| (*kana).to_owned())
}

fn extract_archive(
    archive_path: &Path,
    destination: &Path,
    progress: &mut impl FnMut(usize, usize, &'static str),
) -> Result<(), InstallError> {
    let file = File::open(archive_path).map_err(io_error)?;
    let mut archive = ZipArchive::new(file).map_err(|error| InstallError(error.to_string()))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(InstallError(
            "Voicebank archive contains too many entries".into(),
        ));
    }
    let total = archive.len();
    let mut declared_total = 0_u64;
    for index in 0..archive.len() {
        progress(index, total, "Extracting voicebank archive");
        let mut entry = archive
            .by_index(index)
            .map_err(|error| InstallError(error.to_string()))?;
        let decoded_name = archive_entry_name(entry.name_raw(), entry.name()).replace('\\', "/");
        let relative = Path::new(&decoded_name);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(InstallError(format!(
                "Unsafe path in voicebank archive: {}",
                entry.name()
            )));
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(InstallError(format!(
                "Symbolic links are not allowed in voicebank archives: {}",
                entry.name()
            )));
        }
        let declared_size = entry.size();
        if declared_size > MAX_ENTRY_SIZE {
            return Err(InstallError(format!(
                "Archive entry is too large: {}",
                entry.name()
            )));
        }
        declared_total = declared_total
            .checked_add(declared_size)
            .ok_or_else(|| InstallError("Voicebank archive size overflow".into()))?;
        if declared_total > MAX_ARCHIVE_SIZE {
            return Err(InstallError(
                "Voicebank archive exceeds the 4 GiB install limit".into(),
            ));
        }
        let output_path = destination.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&output_path).map_err(io_error)?;
        } else {
            if let Some(parent) = output_path.parent() {
                fs::create_dir_all(parent).map_err(io_error)?;
            }
            let mut output = File::create(&output_path).map_err(io_error)?;
            let copied = std::io::copy(&mut entry, &mut output).map_err(io_error)?;
            if copied != declared_size {
                return Err(InstallError(format!(
                    "Incomplete archive entry: {}",
                    output_path.display()
                )));
            }
            output.flush().map_err(io_error)?;
        }
    }
    progress(total, total, "Validating voicebank");
    Ok(())
}

fn archive_entry_name(raw: &[u8], fallback: &str) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    let (name, errors) = SHIFT_JIS.decode_without_bom_handling(raw);
    if errors {
        fallback.to_owned()
    } else {
        name.into_owned()
    }
}

// Earlier installs decoded Shift-JIS ZIP names as CP437. Resolve their paths
// without renaming or rewriting the user's installed bank.
fn legacy_zip_name(name: &str) -> Option<String> {
    const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■ ";
    let (bytes, _, errors) = SHIFT_JIS.encode(name);
    if errors {
        return None;
    }
    let high: Vec<_> = CP437_HIGH.chars().collect();
    Some(
        bytes
            .iter()
            .map(|&byte| {
                if byte < 128 {
                    char::from(byte)
                } else {
                    high[usize::from(byte - 128)]
                }
            })
            .collect(),
    )
}

fn locate_voicebank_root(staging: &Path) -> Result<PathBuf, InstallError> {
    let mut directories = vec![staging.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let mut has_character = false;
        for entry in fs::read_dir(&directory).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            if entry.file_type().map_err(io_error)?.is_dir() {
                directories.push(path);
            } else if path.file_name().is_some_and(|name| {
                name.eq_ignore_ascii_case("character.txt")
                    || name.eq_ignore_ascii_case("character.yaml")
                    || name.eq_ignore_ascii_case("character.yml")
            }) {
                has_character = true;
            }
        }
        if has_character {
            return Ok(directory);
        }
    }
    Err(InstallError(
        "No character.txt, character.yaml or character.yml found".into(),
    ))
}

fn load_voicebank(root: PathBuf) -> Result<Voicebank, InstallError> {
    let file = |name: &str| bank_file(&root, name).map(|path| root.join(path));
    let character_yaml = file("character.yaml").or_else(|| file("character.yml"));
    let mut info = VoicebankInfo::default();
    if let Some(presamp_ini) = file("presamp.ini") {
        match read_voicebank_text(&presamp_ini) {
            Ok(contents) => info.presamp = PresampConfig::parse(&contents),
            Err(error) => info
                .warnings
                .push(format!("presamp.ini could not be read: {error}")),
        }
    }
    if let Some(character_txt) = file("character.txt") {
        parse_character_text(&mut info, &read_voicebank_text(&character_txt)?);
    }
    if let Some(character_yaml) = character_yaml {
        let contents = read_voicebank_text(&character_yaml)?;
        match serde_yaml::from_str::<serde_yaml::Value>(&contents) {
            Ok(yaml) => apply_yaml_metadata(&mut info, &yaml),
            Err(error) => info
                .warnings
                .push(format!("character.yaml could not be parsed: {error}")),
        }
    }
    for target in [&mut info.image, &mut info.portrait] {
        if let Some(configured) = target.take() {
            *target = bank_file(&root, &configured.to_string_lossy());
            if target.is_none() {
                info.warnings
                    .push(format!("Missing image: {}", configured.display()));
            }
        }
    }
    if info.image.is_none() {
        info.image = [
            "character.png",
            "character.bmp",
            "icon.png",
            "image.png",
            "icon.bmp",
            "portrait.png",
        ]
        .iter()
        .find_map(|name| bank_file(&root, name))
        .or_else(|| info.portrait.clone());
    }
    if info.name.trim().is_empty() {
        info.name = root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("UTAU voicebank")
            .to_owned();
    }
    if info.subbanks.is_empty() {
        let map = root.join("prefix.map");
        if map.is_file() {
            load_prefix_map(&map, "", &mut info.subbanks)?;
        }
        let directory = root.join("prefix");
        if directory.is_dir() {
            for entry in fs::read_dir(directory).map_err(io_error)? {
                let path = entry.map_err(io_error)?.path();
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("map"))
                {
                    let color = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default();
                    load_prefix_map(&path, color, &mut info.subbanks)?;
                    if !color.is_empty() && !info.voice_colors.iter().any(|item| item == color) {
                        info.voice_colors.push(color.to_owned());
                    }
                }
            }
        }
    }
    info.subbanks
        .sort_by_key(|s| std::cmp::Reverse(s.prefix.len() + s.suffix.len()));
    let mut directories = vec![root.clone()];
    let mut samples = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            if entry.file_type().map_err(io_error)?.is_dir() {
                directories.push(path);
            } else if path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("oto.ini"))
            {
                parse_oto_file(&root, &path, &mut samples, &mut info.warnings)?;
            }
        }
    }
    info.sample_count = samples.len();
    if samples.is_empty() {
        info.warnings.push(
            "No valid oto.ini entries were found; this bank may not be a valid UTAU voicebank"
                .into(),
        );
    }
    if info
        .default_phonemizer
        .as_deref()
        .is_none_or(|id| id.trim().is_empty())
        && let Some(phonemizer) = infer_default_phonemizer(&samples)
    {
        info.default_phonemizer = Some(phonemizer.to_owned());
    }
    let mut aliases = HashMap::new();
    for (i, s) in samples.iter().enumerate() {
        aliases.entry(s.alias.clone()).or_insert(i);
    }
    Ok(Voicebank {
        aliases,
        presamp_cache: Arc::default(),
        root,
        info,
        samples,
    })
}

// Keep paths relative so that moving the staging directory preserves every reference.
fn bank_file(root: &Path, name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in Path::new(&name.replace('\\', "/")).components() {
        let file = match part {
            Component::CurDir => continue,
            Component::Normal(file) => file,
            _ => return None,
        };
        let dir = root.join(&path);
        if dir.join(file).exists() {
            path.push(file);
        } else {
            let legacy = file.to_str().and_then(legacy_zip_name);
            path.push(
                fs::read_dir(dir)
                    .ok()?
                    .flatten()
                    .map(|e| e.file_name())
                    .find(|n| {
                        n.eq_ignore_ascii_case(file)
                            || legacy.as_ref().is_some_and(|legacy| {
                                n.eq_ignore_ascii_case(std::ffi::OsStr::new(legacy))
                            })
                    })?,
            );
        }
        if root.join(&path).is_symlink() {
            return None;
        }
    }
    root.join(&path).is_file().then_some(path)
}

fn parse_character_text(info: &mut VoicebankInfo, contents: &str) {
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=').or_else(|| line.split_once(':')) else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "name" | "名前" if info.name.is_empty() => info.name = value.to_owned(),
            "author" | "created by" => info.author = nonempty(value),
            "voice" | "cv" => info.voice = nonempty(value),
            "image" => info.image = nonempty(value).map(PathBuf::from),
            _ => {}
        }
    }
}

fn apply_yaml_metadata(info: &mut VoicebankInfo, yaml: &serde_yaml::Value) {
    let value = |key: &str| {
        yaml.as_mapping()?
            .iter()
            .find(|(name, _)| {
                name.as_str()
                    .is_some_and(|name| name.replace('_', "").eq_ignore_ascii_case(key))
            })
            .map(|(_, value)| value)
    };
    let field = |key: &str| nonempty(value(key)?.as_str()?.trim());
    if let Some(name) = field("name") {
        info.name = name;
    }
    info.author = field("author").or(info.author.take());
    info.voice = field("voice").or(info.voice.take());
    info.singer_type = field("singerType");
    info.default_phonemizer = field("defaultPhonemizer");
    if let Some(names) = value("localizedNames").and_then(serde_yaml::Value::as_mapping) {
        for (language, name) in names {
            if let (Some(language), Some(name)) = (language.as_str(), name.as_str()) {
                info.localized_names
                    .insert(language.to_owned(), name.to_owned());
            }
        }
    }
    if let Some(subbanks) = value("subbanks").and_then(serde_yaml::Value::as_sequence) {
        for subbank in subbanks {
            let ranges = subbank
                .get("tone_ranges")
                .or_else(|| subbank.get("toneRanges"))
                .and_then(serde_yaml::Value::as_sequence);
            let tones: Vec<_> = ranges
                .into_iter()
                .flatten()
                .filter_map(serde_yaml::Value::as_str)
                .filter_map(tone_range)
                .flatten()
                .collect();
            if ranges.is_some_and(|r| !r.is_empty()) && tones.is_empty() {
                continue;
            }
            let string = |k: &str| subbank[k].as_str().unwrap_or_default().to_owned();
            info.subbanks.push(Subbank {
                tones,
                prefix: string("prefix"),
                suffix: string("suffix"),
                color: string("color"),
            });
            if let Some(color) = subbank.get("color").and_then(serde_yaml::Value::as_str) {
                if !color.trim().is_empty()
                    && !info.voice_colors.iter().any(|existing| existing == color)
                {
                    info.voice_colors.push(color.to_owned());
                }
            }
        }
    }
    info.image = field("image")
        .or_else(|| field("icon"))
        .map(PathBuf::from)
        .or(info.image.take());
    info.portrait = field("portrait").map(PathBuf::from);
    info.portrait_opacity = value("portraitOpacity")
        .and_then(serde_yaml::Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.67)
        .clamp(0., 1.) as f32;
    info.portrait_height = value("portraitHeight")
        .and_then(serde_yaml::Value::as_u64)
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
}

fn infer_default_phonemizer(samples: &[OtoSample]) -> Option<&'static str> {
    let mut has_vcv_onset = false;
    let mut has_vcv_transition = false;
    for sample in samples {
        let alias = sample.alias.trim();
        if let Some(rest) = alias.strip_prefix("- ") {
            if !rest.trim().is_empty() {
                has_vcv_onset = true;
            }
        } else if let Some((prefix, rest)) = alias.split_once(' ') {
            if matches!(prefix, "a" | "i" | "u" | "e" | "o" | "n" | "N" | "*")
                && !rest.trim().is_empty()
            {
                has_vcv_transition = true;
            }
        }
    }
    (has_vcv_onset && has_vcv_transition).then_some(crate::phonemizer::Phonemizer::JapaneseVcv.id())
}

fn parse_oto_file(
    root: &Path,
    path: &Path,
    samples: &mut Vec<OtoSample>,
    warnings: &mut Vec<String>,
) -> Result<(), InstallError> {
    let contents = read_voicebank_text(path)?;
    for (line_index, line) in contents.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((wav, values)) = line.split_once('=') else {
            warnings.push(format!(
                "{}:{}: malformed oto.ini entry",
                path.display(),
                line_index + 1
            ));
            continue;
        };
        let fields: Vec<_> = values.split(',').map(str::trim).collect();
        let alias = fields
            .first()
            .filter(|field| !field.is_empty())
            .copied()
            .unwrap_or_else(|| {
                Path::new(wav.trim())
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .trim()
            });
        if alias.is_empty() {
            warnings.push(format!(
                "{}:{}: empty sample alias",
                path.display(),
                line_index + 1
            ));
            continue;
        }
        let parse_time = |index: usize| -> Result<f64, String> {
            fields
                .get(index)
                .filter(|value| !value.is_empty())
                .map_or(Ok(0.0), |value| {
                    value
                        .parse::<f64>()
                        .ok()
                        .filter(|number| number.is_finite())
                        .ok_or_else(|| format!("invalid timing value {value:?}"))
                })
        };
        let times = match (
            parse_time(1),
            parse_time(2),
            parse_time(3),
            parse_time(4),
            parse_time(5),
        ) {
            (Ok(offset_ms), Ok(consonant_ms), Ok(cutoff_ms), Ok(preutter_ms), Ok(overlap_ms)) => {
                [offset_ms, consonant_ms, cutoff_ms, preutter_ms, overlap_ms]
            }
            _ => {
                warnings.push(format!(
                    "{}:{}: invalid oto.ini timing values",
                    path.display(),
                    line_index + 1
                ));
                continue;
            }
        };
        let wav_path = Path::new(wav.trim());
        if wav_path.is_absolute()
            || !wav_path
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            warnings.push(format!(
                "{}:{}: unsafe sample path",
                path.display(),
                line_index + 1
            ));
            continue;
        }
        let Some(parent) = path.parent() else {
            continue;
        };
        let Some(relative_wav) = bank_file(parent, wav.trim()) else {
            warnings.push(format!(
                "{}:{}: missing sample file {}",
                path.display(),
                line_index + 1,
                wav_path.display()
            ));
            continue;
        };
        let full_wav = parent.join(relative_wav);
        let relative = full_wav
            .strip_prefix(root)
            .map_err(|error| InstallError(error.to_string()))?
            .to_path_buf();
        samples.push(OtoSample {
            alias: alias.to_owned(),
            wav: relative,
            offset_ms: times[0],
            consonant_ms: times[1],
            cutoff_ms: times[2],
            preutter_ms: times[3],
            overlap_ms: times[4],
        });
    }
    Ok(())
}

fn read_voicebank_text(path: &Path) -> Result<String, InstallError> {
    let bytes = fs::read(path).map_err(io_error)?;
    if let Ok(text) = std::str::from_utf8(&bytes) {
        return Ok(text.trim_start_matches('\u{feff}').to_owned());
    }
    let (text, _, _) = SHIFT_JIS.decode(&bytes);
    Ok(text.into_owned())
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

fn io_error(error: std::io::Error) -> InstallError {
    InstallError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voicebank_identity_matches_canonical_name_or_relative_path() {
        let bank = Voicebank {
            root: PathBuf::new(),
            info: VoicebankInfo {
                name: "Kasane Teto".into(),
                ..VoicebankInfo::default()
            },
            samples: Vec::new(),
            aliases: HashMap::new(),
            presamp_cache: Arc::default(),
        };

        assert!(bank.matches_identity("kasane teto", None));
        assert!(bank.matches_identity("重音テト", Some("重音テト")));
        assert!(!bank.matches_identity("other", Some("Kasane Teto/")));
    }

    #[test]
    fn installed_voicebank_scan_owns_directory_filtering_and_reports_progress() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("utau-scan-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("valid")).unwrap();
        fs::write(root.join("valid/character.txt"), "name=Valid bank\n").unwrap();
        fs::create_dir(root.join("invalid")).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        fs::write(root.join(".hidden/character.txt"), "name=Hidden bank\n").unwrap();
        fs::create_dir(root.join("synthv")).unwrap();
        fs::write(root.join("synthv/voice.nofs"), "not a UTAU bank").unwrap();
        fs::create_dir(root.join("synthv-Native SV2 voice")).unwrap();
        fs::write(
            root.join("synthv-Native SV2 voice/model.dnni"),
            "not a UTAU bank",
        )
        .unwrap();
        fs::create_dir_all(root.join("v6-HATSUNE/package")).unwrap();
        fs::write(root.join("v6-HATSUNE/package/v6.yaml"), "bank_id: MIKU").unwrap();
        fs::write(root.join("v6-HATSUNE/package/bank.json"), "{}").unwrap();
        fs::write(
            root.join("v6-HATSUNE/package/character.txt"),
            "name=V6 bank\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("v7-Kazehiki/package")).unwrap();
        fs::write(
            root.join("v7-Kazehiki/package/Kazehiki.vmanifest"),
            "Format=vocaloid/7/voice-bank-manifest.v1",
        )
        .unwrap();
        fs::write(
            root.join("v7-Kazehiki/package/character.txt"),
            "name=V7 prefixed bank\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("KazehikiV_V7.0")).unwrap();
        fs::write(
            root.join("KazehikiV_V7.0/Kazehiki.vmanifest"),
            "Format=vocaloid/7/voice-bank-manifest.v1",
        )
        .unwrap();
        fs::write(
            root.join("KazehikiV_V7.0/character.txt"),
            "name=V7 manifest bank\n",
        )
        .unwrap();
        fs::write(root.join("not-a-directory.txt"), "ignored").unwrap();

        let mut progress = Vec::new();
        let (banks, warnings) = scan_installed_voicebanks(&root, |index, total, stage| {
            progress.push((index, total, stage));
        });

        assert_eq!(banks.len(), 1);
        assert_eq!(banks[0].info.name, "Valid bank");
        assert_eq!(warnings.len(), 1);
        assert_eq!(progress.len(), 2);
        assert!(
            progress
                .iter()
                .all(|(_, total, stage)| { *total == 2 && *stage == "Indexing voicebanks" })
        );

        let neutral_scan = scan_voice_choices(&root, &mut |_| {}).unwrap();
        assert_eq!(neutral_scan.voices.len(), 1);
        assert_eq!(neutral_scan.voices[0].engine_id, "utau");
        assert_eq!(neutral_scan.voices[0].name, "Valid bank");
        assert_eq!(neutral_scan.voices[0].root_path, root.join("valid"));
        assert_eq!(neutral_scan.voices[0].voice_path, root.join("valid"));
        assert_eq!(neutral_scan.warnings.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn voice_sample_cache_owns_alias_tone_and_color_keying() {
        let bank = Voicebank {
            root: PathBuf::new(),
            info: VoicebankInfo::default(),
            samples: Vec::new(),
            aliases: HashMap::new(),
            presamp_cache: Arc::default(),
        };
        let mut cache = VoiceSampleCache::default();

        assert!(cache.load(&bank, "missing", 60, "").unwrap().is_none());
        assert!(cache.load(&bank, "missing", 60, "").unwrap().is_none());
        assert!(cache.load(&bank, "missing", 60, "soft").unwrap().is_none());
        assert_eq!(cache.samples.len(), 2);
    }

    #[test]
    fn adjacent_phone_overlap_limits_preutter_and_builds_previous_tail() {
        let mut previous = PhoneOverlapTiming {
            start_ms: 0.,
            duration_ms: 100.,
            preutter_ms: 20.,
            ..Default::default()
        };
        let mut current = PhoneOverlapTiming {
            start_ms: 100.,
            duration_ms: 200.,
            preutter_ms: 120.,
            overlap_ms: 60.,
            ..Default::default()
        };

        apply_phone_overlap(&mut previous, &mut current, 0., 0.);

        assert_eq!(current.preutter_ms, 100.);
        assert_eq!(current.overlap_ms, 50.);
        assert!(current.overlapped);
        assert_eq!(previous.tail_intrude_ms, 100.);
        assert_eq!(previous.tail_overlap_ms, 50.);
    }

    #[test]
    fn initial_phone_timing_applies_expression_deltas() {
        assert_eq!(apply_initial_phone_timing(10., 4., -15., 3.), (0., 7.));
    }

    #[test]
    fn phrase_segment_preparation_applies_utau_sample_and_duration_rules() {
        let prepared = worldline::prepare_phrase_segment(worldline::PhraseSegmentInput {
            sample: Arc::new(VoiceSample {
                samples: vec![0.1, -0.1],
                sample_rate: 44_100,
                source_path: PathBuf::new(),
                offset_ms: 20.,
                cutoff_ms: -5.,
                consonant_ms: 20.,
                preutter_ms: 10.,
                overlap_ms: 0.,
            }),
            velocity: 100,
            volume: 80.,
            direct: false,
            flags: vec![("g+10".into(), None)],
            start_ms: 200.,
            phrase_origin_ms: 100.,
            duration_ms: 100.,
            preutter_ms: 40.,
            tail_intrude_ms: 5.,
            tail_overlap_ms: 5.,
            output_end_ms: 300.,
            fade_in_ms: 10.,
            fade_out_ms: 20.,
        });

        assert_eq!(prepared.skip_over_ms, -10.);
        assert_eq!(prepared.segment.offset_ms, 0.);
        assert_eq!(prepared.segment.cutoff_ms, -25.);
        assert_eq!(prepared.segment.consonant_ms, 40.);
        assert_eq!(prepared.segment.duration_ms, 200.);
        assert_eq!(prepared.segment.position_ms, 60.);
        assert_eq!(prepared.segment.length_ms, 140.);
        assert_eq!(prepared.segment.fade_in_ms, 10.);
        assert_eq!(prepared.segment.fade_out_ms, 20.);
        assert_eq!(prepared.segment.flags, [("g+10".into(), None)]);
    }

    #[test]
    fn phrase_sample_validation_matches_utau_cutoff_limits() {
        let mut sample = VoiceSample {
            samples: vec![0.; 1000],
            sample_rate: 1000,
            source_path: PathBuf::new(),
            offset_ms: 100.,
            cutoff_ms: -900.,
            consonant_ms: 80.,
            preutter_ms: 80.,
            overlap_ms: 0.,
        };
        assert_eq!(worldline::validate_phrase_sample(&sample, 100, 80.), Ok(()));
        assert_eq!(worldline::validate_phrase_sample(&sample, 100, 90.), Ok(()));

        sample.cutoff_ms = -950.;
        assert_eq!(
            worldline::validate_phrase_sample(&sample, 100, 80.),
            Err("Oto cutoff exceeds audio duration")
        );

        sample.cutoff_ms = 950.;
        assert_eq!(
            worldline::validate_phrase_sample(&sample, 100, 80.),
            Err("Oto cutoff is before offset")
        );
    }

    #[test]
    fn phone_timing_uses_utau_velocity_stretch() {
        assert_eq!(worldline::scale_phone_timing(80., 12., 100), (80., 12.));
        let (preutter, overlap) = worldline::scale_phone_timing(80., 12., 0);
        assert_eq!(preutter, 160.);
        assert_eq!(overlap, 24.);
    }

    #[test]
    fn phone_fades_apply_utau_overlap_defaults_and_expression_deltas() {
        assert_eq!(
            worldline::phone_fade_timing(false, 0., 0., 0., 0.),
            worldline::PhoneFadeTiming {
                fade_in_ms: 5.,
                fade_out_ms: 35.,
            }
        );
        assert_eq!(
            worldline::phone_fade_timing(true, 12., 8., -20., -50.),
            worldline::PhoneFadeTiming {
                fade_in_ms: 5.,
                fade_out_ms: 0.,
            }
        );
        assert_eq!(
            worldline::phone_fade_timing(true, 12., 18., 3., 4.),
            worldline::PhoneFadeTiming {
                fade_in_ms: 15.,
                fade_out_ms: 22.,
            }
        );
    }

    #[test]
    fn modp_phone_context_builds_adjacent_envelope_with_utau_fades() {
        let context = worldline::modp_phone_context(
            worldline::ModpPhoneTimingInput {
                start_ms: 100.,
                duration_ms: 200.,
                preutter_ms: 40.,
                tail_intrude_ms: 20.,
                tail_overlap_ms: 10.,
                overlapped: true,
                overlap_ms: 12.,
                attack_delta_ms: 3.,
                release_delta_ms: 4.,
            },
            Some(worldline::ModpPhonePosition {
                start_ms: 0.,
                duration_ms: 100.,
            }),
            Some(worldline::ModpPhonePosition {
                start_ms: 301.,
                duration_ms: 50.,
            }),
        );

        assert_eq!(context.fade_in_ms, 15.);
        assert_eq!(context.fade_out_ms, 14.);
        assert!(context.previous_adjacent);
        assert!(!context.next_adjacent);
        assert!((context.envelope_start - 15. / 230.).abs() < 1e-12);
        assert!((context.envelope_end - 216. / 230.).abs() < 1e-12);
    }

    #[test]
    fn phrase_ranges_split_only_at_positive_gaps() {
        let timing = [
            worldline::PhraseTiming {
                start_ms: 0.,
                end_ms: 100.,
            },
            worldline::PhraseTiming {
                start_ms: 100.,
                end_ms: 180.,
            },
            worldline::PhraseTiming {
                start_ms: 179.,
                end_ms: 230.,
            },
            worldline::PhraseTiming {
                start_ms: 230.1,
                end_ms: 300.,
            },
        ];

        assert_eq!(worldline::phrase_ranges(&timing), [0..3, 3..4]);
        assert!(worldline::phrase_ranges(&[]).is_empty());
    }

    #[test]
    fn phone_phrase_batches_preserve_boundary_and_accumulated_lookahead_rules() {
        let timing = [
            worldline::PhraseTiming {
                start_ms: 0.,
                end_ms: 100.,
            },
            worldline::PhraseTiming {
                start_ms: 50.,
                end_ms: 200.,
            },
            worldline::PhraseTiming {
                start_ms: 150.,
                end_ms: 160.,
            },
            worldline::PhraseTiming {
                start_ms: 200.0005,
                end_ms: 240.,
            },
            worldline::PhraseTiming {
                start_ms: 240.002,
                end_ms: 280.,
            },
        ];

        assert_eq!(
            worldline::phone_phrase_batches(&timing, 0.001),
            [
                worldline::PhonePhraseBatch {
                    start: 0,
                    lookahead_end: 4,
                },
                worldline::PhonePhraseBatch {
                    start: 3,
                    lookahead_end: 4,
                },
                worldline::PhonePhraseBatch {
                    start: 4,
                    lookahead_end: 5,
                },
            ]
        );
        assert!(worldline::phone_phrase_batches(&[], 0.001).is_empty());
    }

    #[test]
    fn phrase_pitch_sampling_uses_world_hop_and_five_tick_runs() {
        let frame_ms = worldline::phrase_hop_duration_ms();
        assert_eq!(worldline::phrase_frame_count(frame_ms * 2.), 2);
        assert_eq!(worldline::phrase_frame_count(frame_ms * 2.1), 3);

        let first = [10., 20., 30.];
        let latest = [40., 50.];
        let runs = [
            worldline::PhrasePitchRun {
                start_tick: 0,
                values: &first,
            },
            worldline::PhrasePitchRun {
                start_tick: 5,
                values: &latest,
            },
        ];
        assert_eq!(worldline::sample_phrase_pitch(&runs, 0.), Some(10.));
        assert_eq!(worldline::sample_phrase_pitch(&runs, 5.), Some(40.));
        assert_eq!(worldline::sample_phrase_pitch(&runs, 10.), Some(50.));
        assert_eq!(worldline::sample_phrase_pitch(&runs, 30.), Some(50.));
        assert_eq!(worldline::sample_phrase_pitch(&[], 0.), None);
    }

    #[test]
    fn modp_pitch_applies_source_vowel_pitch_on_the_phrase_grid() {
        let sample = VoiceSample {
            samples: vec![0.; 1000],
            sample_rate: 44_100,
            source_path: PathBuf::new(),
            offset_ms: 0.,
            cutoff_ms: 0.,
            consonant_ms: 20.,
            preutter_ms: 0.,
            overlap_ms: 0.,
        };
        let frq = worldline::SourcePitchAnalysis {
            hop_size: 441,
            average_f0: 220.,
            f0: vec![220., 220., 440., 440., 440., 440., 440., 440., 440., 440.],
        };
        let mut pitch = vec![0.; 80];

        worldline::apply_modp_pitch(
            &mut pitch,
            &sample,
            &frq,
            worldline::ModpPitchTiming {
                pitch_start_tick: -100,
                phone_position_tick: 0,
                phone_end_tick: 200,
                tempo_bpm: 120.,
                velocity: 100,
                modp: 100.,
                preutter_ms: 0.,
                tail_intrude_ms: 0.,
                tail_overlap_ms: 0.,
                previous_adjacent: false,
                next_adjacent: false,
                envelope_start: 0.,
                envelope_end: 1.,
            },
        );

        assert!(pitch.iter().any(|value| *value > 0.));
    }

    #[test]
    fn phonemizer_offset_validation_reserves_ten_ticks_before_next_phone() {
        let mut phones = [(0, 140), (120, 20), (240, 0)];

        phonemizer::clamp_phone_offsets(&mut phones);

        assert_eq!(phones, [(0, 130), (120, 20), (240, 0)]);
    }

    #[test]
    fn phrase_curves_convert_utau_expression_units_for_world() {
        let prepared = worldline::prepare_phrase_curves(worldline::PhraseCurveInput {
            pitch_cents: &[6900., 6000.],
            gender: &[-100., 0., 100.],
            tension: &[0.],
            breathiness: &[50.],
            voicing: &[0., 50., 100.],
        });

        assert_eq!(prepared.f0, [440., 261.6255653005986]);
        assert_eq!(prepared.gender, [0., 0.5, 1.]);
        assert_eq!(prepared.tension, [0.5]);
        assert_eq!(prepared.breathiness, [0.75]);
        assert_eq!(prepared.voicing, [0., 0.5, 1.]);
    }

    #[test]
    fn japanese_zip_names_and_legacy_installed_samples_remain_readable() {
        let (raw, _, errors) = SHIFT_JIS.encode("足立レイ/あ.wav");
        assert!(!errors);
        assert_eq!(archive_entry_name(&raw, "incorrect"), "足立レイ/あ.wav");
        assert_eq!(
            archive_entry_name("足立レイ/あ.wav".as_bytes(), "incorrect"),
            "足立レイ/あ.wav"
        );

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!(
                "legacy-zip-regression-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("character.txt"), "name=fixture\n").unwrap();
        let legacy_wav = legacy_zip_name("あ.wav").unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(root.join(&legacy_wav), spec).unwrap();
        for value in [0_i16, 8192, -8192, 16384] {
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();
        let (oto, _, errors) = SHIFT_JIS.encode("あ.wav=あ,0,0,0,0,0\n");
        assert!(!errors);
        fs::write(root.join("oto.ini"), oto).unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        assert_eq!(bank.samples.len(), 1);
        let sample = bank.decode(bank.mapped_oto("あ", 60, "").unwrap()).unwrap();
        assert_eq!(sample.samples, [0.0, 0.25, -0.25, 0.5]);
        assert!(root.join(&legacy_wav).is_file());
        for name in ["character.txt", "oto.ini", legacy_wav.as_str()] {
            fs::remove_file(root.join(name)).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn presamp_reload_tracks_creation_updates_and_deletion_across_bank_clones() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("presamp-reload-{}", std::process::id()));
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("character.txt"), "name=presamp-fixture\n").unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        let clone = bank.clone();
        let expire = || {
            bank.presamp_cache
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .checked_at -= Duration::from_secs(1);
        };
        assert_eq!(bank.current_presamp().replace_lyric("a".into()), "あ");
        fs::write(root.join("presamp.ini"), "[REPLACE]\na=い\n").unwrap();
        expire();
        let first = clone.current_presamp();
        assert_eq!(first.replace_lyric("a".into()), "い");
        fs::write(root.join("presamp.ini"), "[REPLACE]\na=うぉ\n").unwrap();
        expire();
        assert_eq!(bank.current_presamp().replace_lyric("a".into()), "うぉ");
        assert_eq!(first.replace_lyric("a".into()), "い");
        fs::remove_file(root.join("presamp.ini")).unwrap();
        expire();
        assert_eq!(clone.current_presamp().replace_lyric("a".into()), "あ");
        fs::remove_file(root.join("character.txt")).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn prefix_map_selects_octave_sample_and_negative_cutoff_ends_after_offset() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("utau-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("character.txt"), "name=fixture\n").unwrap();
        fs::write(root.join("prefix.map"), "C4\tC4\t\n").unwrap();
        fs::create_dir_all(root.join("prefix")).unwrap();
        fs::write(root.join("prefix/blue.map"), "C4\tC4\t\n").unwrap();
        let wav = root.join("sample.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 1000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
        for sample in 0..1000 {
            writer.write_sample(sample as i16).unwrap();
        }
        writer.finalize().unwrap();
        fs::write(
            root.join("oto.ini"),
            "sample.wav=C4kablue,100,80,-20,30,12\nsample.wav=C4ka,100,80,-20,30,12\nsample.wav=ka,0,80,0,0,0\n",
        )
        .unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        let oto = bank.resolve("ka", 60, "").unwrap();
        assert_eq!(oto.offset_ms, 100.);
        assert_eq!(bank.resolve("ka", 60, "blue").unwrap().alias, "C4kablue");
        assert_eq!(bank.mapped_oto("ka", 60, "").unwrap().alias, "C4ka");
        assert_eq!(bank.mapped_oto("ka", 60, "blue").unwrap().alias, "C4kablue");
        let sample = bank.decode(oto).unwrap();
        let region = sample.region();
        assert_eq!(region.start, 100);
        assert_eq!(region.end, 120);
        assert_eq!(sample.consonant_ms, 80.);
        assert_eq!(sample.preutter_ms, 30.);
        assert_eq!(sample.overlap_ms, 12.);
        assert!((VoiceSample::stretch(100) - 1.).abs() < 1e-9);
        assert!((VoiceSample::stretch(50) - 2f64.sqrt()).abs() < 1e-9);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn voicebank_cache_snapshot_and_metadata_revalidation() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("bank-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("character.txt"), "name=first\n").unwrap();
        let snapshot = VoicebankCache::new();
        let first = snapshot.load(&root).unwrap();
        fs::write(root.join("character.txt"), "name=second-longer\n").unwrap();
        let cached_snapshot = snapshot.load(&root).unwrap();
        assert!(Arc::ptr_eq(&first, &cached_snapshot));
        let revalidating = VoicebankCache::revalidating();
        let before = revalidating.load(&root).unwrap();
        fs::write(root.join("character.txt"), "name=third-even-longer\n").unwrap();
        let after = revalidating.load(&root).unwrap();
        assert!(!Arc::ptr_eq(&before, &after));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loader_infers_japanese_vcv_phonemizer_only_for_vcv_alias_banks() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("vcv-inference-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("character.txt"), "name=vcv-fixture\n").unwrap();
        fs::write(
            root.join("oto.ini"),
            "a.wav=- あ,0,0,0,0,0\na.wav=a い,0,0,0,0,0\n",
        )
        .unwrap();
        fs::write(root.join("a.wav"), []).unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        assert_eq!(
            bank.info.default_phonemizer.as_deref(),
            Some(phonemizer::Phonemizer::JapaneseVcv.id())
        );

        fs::write(root.join("oto.ini"), "a.wav=a,0,0,0,0,0\n").unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        assert_eq!(bank.info.default_phonemizer, None);

        fs::write(
            root.join("character.yaml"),
            "default_phonemizer: OpenUtau.Plugin.Builtin.JapanesePresampPhonemizer\n",
        )
        .unwrap();
        fs::write(
            root.join("oto.ini"),
            "a.wav=- あ,0,0,0,0,0\na.wav=a い,0,0,0,0,0\n",
        )
        .unwrap();
        let bank = load_installed_voicebank(&root).unwrap();
        assert_eq!(
            bank.info.default_phonemizer.as_deref(),
            Some(phonemizer::Phonemizer::JapanesePresamp.id())
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sample_cache_reuses_and_invalidates_on_wav_change() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/work")
            .join(format!("sample-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("character.txt"), "name=fixture\n").unwrap();
        fs::write(root.join("oto.ini"), "a.wav=a,0,0,0,0,0\n").unwrap();
        let write_wav = |values: &[i16]| {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(root.join("a.wav"), spec).unwrap();
            for value in values {
                writer.write_sample(*value).unwrap();
            }
            writer.finalize().unwrap();
        };
        write_wav(&[0, 8192, -8192, 16384]);
        let bank = load_installed_voicebank(&root).unwrap();
        let first = cached_voice_sample(&bank, "a", 60, "").unwrap().unwrap();
        let second = cached_voice_sample(&bank, "a", 60, "").unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        write_wav(&[0, 4096, -4096, 8192, 1024]);
        let updated = cached_voice_sample(&bank, "a", 60, "").unwrap().unwrap();
        assert!(!Arc::ptr_eq(&first, &updated));
        assert_eq!(updated.samples.len(), 5);
        fs::remove_dir_all(root).unwrap();
    }
}
