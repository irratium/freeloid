//! Phoneme timing: feature rows, VTMG post-processing, tick edits and
//! silence-cut sectioning.

use std::collections::HashMap;

use crate::score_features;
use crate::types::{V6Note, V6Phoneme};
use crate::vtmg_model::VtmgModel;

/// Feature width of one timing row.
pub const WIDTH: usize = 26 + 4 * 14;

/// Default timing conditions per S5 language (JP, EN, ZH).
pub const CONDITIONS: [[i32; 5]; 3] = [[8, 10, 15, 17, 19], [2, 5, 3, 0, 1], [20, 2, 8, 1, 24]];

const NONE: i32 = 14;

#[derive(Clone)]
struct Record {
    start: f64,
    end: f64,
    midi: i32,
    rest: bool,
    phonemes: Vec<String>,
    meter: i32,
    position: f32,
    flag: bool,
}

impl Record {
    fn pad() -> Self {
        Self {
            start: 0.0,
            end: 2.0,
            midi: -1,
            rest: true,
            phonemes: vec!["sil".to_owned()],
            meter: 0,
            position: 0.0,
            flag: false,
        }
    }
}

fn timing_class(name: &str) -> i32 {
    if name == "junk" {
        return 13;
    }
    let c = score_features::phoneme_class(name);
    if c == 13 {
        NONE
    } else {
        c
    }
}

fn nucleus_index(phonemes: &[String]) -> usize {
    for i in (0..phonemes.len()).rev() {
        if score_features::nuclei().contains(phonemes[i].as_str()) {
            return i;
        }
    }
    0
}

fn to_record(note: &V6Note) -> Record {
    let rest = note.rest() || (note.phonemes.len() == 1 && note.phonemes[0] == "sil");
    let midi = if note.rest() {
        -1
    } else {
        crate::util::round_even_f32(note.pitch.unwrap() * 0.01f32) as i32 + 69
    };
    Record {
        start: note.start,
        end: note.end,
        midi,
        rest,
        phonemes: note.phonemes.clone(),
        meter: note.meter,
        position: note.position,
        flag: note.flag,
    }
}

#[inline]
fn pair(x: f32, lo: f32, hi: f32, output: &mut [f32]) {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    output[0] = 1.0 - t;
    output[1] = t;
}

fn row(cur: &Record, prev: &Record, next: &Record, output: &mut [f32]) {
    let ph = &cur.phonemes;
    let n = ph.len() as i32;
    let onset = nucleus_index(ph) as i32;
    let coda = n - onset - 1;
    output[onset as usize] = 1.0;
    output[(n - onset + 2) as usize] = 1.0;
    let first_cls = if onset > 0 {
        timing_class(&ph[0])
    } else {
        NONE
    };
    output[(6 + first_cls) as usize] = 1.0;
    let onset_cls = if onset > 0 {
        timing_class(&ph[(onset - 1) as usize])
    } else {
        NONE
    };
    output[(21 + onset_cls) as usize] = 1.0;
    let coda_cls = if coda > 0 {
        timing_class(&ph[(n - coda) as usize])
    } else {
        NONE
    };
    output[(36 + coda_cls) as usize] = 1.0;
    let last_cls = if coda > 0 {
        timing_class(&ph[(n - 1) as usize])
    } else {
        NONE
    };
    output[(51 + last_cls) as usize] = 1.0;
    output[66] = if cur.flag { 1.0 } else { 0.0 };
    output[67] = if prev.flag { 1.0 } else { 0.0 };
    output[68] = if next.flag { 1.0 } else { 0.0 };
    output[69] = if cur.rest { 1.0 } else { 0.0 };
    output[70] = if prev.rest { 1.0 } else { 0.0 };
    output[71] = if next.rest { 1.0 } else { 0.0 };
    let diff_prev = if cur.rest || prev.rest {
        0.0f32
    } else {
        (cur.midi - prev.midi) as f32
    };
    pair(diff_prev, -12.0, 12.0, &mut output[72..]);
    let diff_next = if cur.rest || next.rest {
        0.0f32
    } else {
        (next.midi - cur.midi) as f32
    };
    pair(diff_next, -12.0, 12.0, &mut output[74..]);
    pair(
        ((cur.end - cur.start) as f32).ln(),
        (0.05f32).ln(),
        (2.0f32).ln(),
        &mut output[76..],
    );
    let beat = if cur.meter != 0 {
        1.0f32 / cur.meter as f32
    } else {
        f32::INFINITY
    };
    let pos = cur.position as f64;
    const EPS: f64 = 0.0010000000474974513;
    output[78] = if pos.abs() < EPS { 1.0 } else { 0.0 };
    output[79] = if (pos % beat as f64).abs() < EPS {
        1.0
    } else {
        0.0
    };
    output[80] = if (pos % (beat * 0.5f32) as f64).abs() < EPS {
        1.0
    } else {
        0.0
    };
    output[81] = if (pos % (beat * 0.25f32) as f64).abs() < EPS {
        1.0
    } else {
        0.0
    };
}

/// Builds the timing model's feature rows (`Width` floats per row).
pub fn rows(notes: &[V6Note]) -> (Vec<f32>, usize) {
    let mut recs: Vec<Record> = vec![Record::pad(); 3];
    recs.extend(notes.iter().map(to_record));
    recs.extend(vec![Record::pad(); 3]);
    let row_count = recs.len();
    let mut output = vec![0.0f32; row_count * WIDTH];
    for i in 0..row_count {
        let prev = if i > 0 { &recs[i - 1] } else { &recs[0] };
        let next = if i + 1 < row_count {
            &recs[i + 1]
        } else {
            &recs[row_count - 1]
        };
        row(
            &recs[i],
            prev,
            next,
            &mut output[i * WIDTH..(i + 1) * WIDTH],
        );
    }
    (output, row_count)
}

#[derive(Clone)]
struct Entry {
    start: f64,
    names: Vec<String>,
    cls: i32,
    note_start: bool,
    nucleus: bool,
    pitch: f32,
    note: i32,
}

#[derive(Clone)]
struct Split {
    start: f64,
    name: String,
    cls: i32,
    note_start: bool,
    nucleus: bool,
    pitch: f32,
    note: i32,
}

#[inline]
fn t0(x: f32) -> f64 {
    (x as f64 + 1.0) * 0.5 * 0.32 - 0.16
}

#[inline]
fn t1(x: f32) -> f64 {
    (x as f64 + 1.0) * 0.5 * 0.31 + 0.01
}

#[inline]
fn note_pitch(n: &V6Note) -> f32 {
    if n.rest() {
        -10000.0
    } else {
        crate::util::round_even_f32(n.pitch.unwrap() * 0.01f32) * 100.0
    }
}

/// Converts timing network outputs to timed phonemes.
pub fn phonemes(
    notes: &[V6Note],
    outputs: &[f32],
    weights: &HashMap<String, f32>,
) -> Vec<V6Phoneme> {
    let mut entries: Vec<Entry> = Vec::new();
    entries.push(Entry {
        start: 0.0,
        names: vec!["sil".to_owned()],
        cls: -1,
        note_start: true,
        nucleus: true,
        pitch: -100000.0,
        note: 0,
    });
    let mut last_pitch = -100000.0f32;
    for i in 1..notes.len() {
        let prev = &notes[i - 1];
        let cur = &notes[i];
        let ph = &cur.phonemes;
        let pp = &prev.phonemes;
        let onset = nucleus_index(ph);
        let pk = nucleus_index(pp);
        let coda = pp.len() - pk - 1;
        let v = cur.start + t0(outputs[i * 3]);
        // An onset consonant of the current syllable may span the tail of the
        // previous vowel-extension chain. Anchor the allowed consonant region
        // at the syllable that owns that chain instead of its short final
        // extension note, otherwise a 30 ms extender crushes the consonant.
        // Without a current onset, keep the previous note's own boundary so
        // a trailing coda is placed at the end of the extension slot.
        let p_base = if prev.extension_slot && onset > 0 {
            notes[..i]
                .iter()
                .rev()
                .find(|note| !note.extension_slot)
                .map_or(prev.start, |note| note.start)
        } else {
            prev.start
        };
        let p = p_base + t0(outputs[(i - 1) * 3]);
        let onset_duration = if onset > 0 {
            t1(outputs[i * 3 + 1])
        } else {
            0.0
        };
        let a = ((p + v) * 0.5).min(p + 0.06);
        let b = ((a + p) * 0.5).min(p + 0.05);
        let o = (a).max(v - onset_duration);
        let c = b.max(o - t1(outputs[(i - 1) * 3 + 2]));
        if prev.extension_slot {
            // The next onset/coda may span the tail of the extension chain.
            // Collapse trailing extension pitch markers that lie inside it
            // into zero-length markers so timed entries stay sorted while a
            // long extension keeps its own pitch segment.
            let limit = if coda > 0 { c } else { o };
            for entry in entries.iter_mut().rev() {
                if entry.start <= limit {
                    break;
                }
                if entry.names.len() == 1 && entry.names[0] == "-" {
                    entry.start = limit;
                } else {
                    break;
                }
            }
        }
        let pitch = note_pitch(cur);
        let index = i as i32;
        if coda > 0 {
            entries.push(Entry {
                start: c,
                names: pp[pk + 1..].to_vec(),
                cls: prev.language,
                note_start: false,
                nucleus: false,
                pitch: last_pitch,
                note: index - 1,
            });
        }
        if onset > 0 {
            entries.push(Entry {
                start: o,
                names: ph[..onset].to_vec(),
                cls: cur.language,
                note_start: true,
                nucleus: false,
                pitch,
                note: index,
            });
        }
        let coda_extension = !cur.flag
            && ph.first().is_some_and(|name| name == "-");
        if cur.flag || coda_extension {
            entries.push(Entry {
                start: v,
                names: vec!["-".to_owned()],
                cls: cur.language,
                note_start: true,
                nucleus: true,
                pitch,
                note: index,
            });
        } else {
            entries.push(Entry {
                start: v,
                names: vec![ph[onset].clone()],
                cls: cur.language,
                note_start: onset == 0,
                nucleus: true,
                pitch,
                note: index,
            });
        }
        last_pitch = pitch;
    }
    let end = notes.last().unwrap().end;
    let mut split: Vec<Split> = Vec::new();
    for i in 0..entries.len() {
        let e = &entries[i];
        let n = e.names.len();
        if n == 1 {
            split.push(Split {
                start: e.start,
                name: e.names[0].clone(),
                cls: e.cls,
                note_start: e.note_start,
                nucleus: e.nucleus,
                pitch: e.pitch,
                note: e.note,
            });
            continue;
        }
        let span = if i + 1 < entries.len() {
            entries[i + 1].start
        } else {
            end
        } - e.start;
        let mut w: Vec<f64> = Vec::with_capacity(n);
        for name in &e.names {
            w.push(match weights.get(name) {
                Some(weight) => *weight as f64,
                None => span / n as f64,
            });
        }
        let mut total = 0.0f64;
        for &x in &w {
            total += x;
        }
        let mut t = e.start;
        for k in 0..n {
            split.push(Split {
                start: t,
                name: e.names[k].clone(),
                cls: e.cls,
                note_start: k == 0 && e.note_start,
                nucleus: k == n - 1 && e.nucleus,
                pitch: e.pitch,
                note: e.note,
            });
            t += span / total * w[k];
        }
    }
    split[0].pitch = split[1].pitch;
    for i in 1..split.len() {
        if split[i].pitch < -9999.0 {
            split[i].pitch = split[i - 1].pitch;
        }
    }
    split.last_mut().unwrap().cls = -1;
    let mut result: Vec<V6Phoneme> = Vec::with_capacity(split.len());
    for i in 0..split.len() {
        let s = &split[i];
        let phoneme_end = if i + 1 < split.len() {
            split[i + 1].start
        } else {
            end
        };
        let mut phoneme = V6Phoneme::new(
            s.start,
            phoneme_end,
            s.name.clone(),
            s.pitch,
            s.note_start,
            s.nucleus,
            s.cls,
            s.note,
        );
        if s.name == "sil" && i < split.len() - 1 {
            if phoneme.duration() >= 1.0 {
                let mut sil = phoneme.clone();
                let mut br = phoneme.clone();
                sil.end = phoneme.end - 0.6;
                br.start = phoneme.end - 0.6;
                br.name = "br".to_owned();
                result.push(sil);
                result.push(br);
                continue;
            }
            phoneme.name = "br".to_owned();
        }
        result.push(phoneme);
    }
    result
}

/// Runs timing inference for the given notes and condition.
pub fn run(
    model: &VtmgModel,
    notes: &[V6Note],
    condition: i32,
) -> crate::error::Result<Vec<V6Phoneme>> {
    let (input, count) = rows(notes);
    let outputs = model.forward(&input, count as i32, condition)?;
    Ok(phonemes(notes, &outputs, model.consonant_weights()))
}

/// Applies explicit per-note phoneme tick overrides.
pub fn edit(timed: &[V6Phoneme], notes: &[V6Note], tick: f64) -> Vec<V6Phoneme> {
    const VSM_RATE: f64 = 44100.0 / 256.0;
    let mut result = timed.to_vec();
    let mut position = vec![0.0f64; timed.len()];
    for k in 0..timed.len() {
        let note_start = notes[timed[k].note as usize].start;
        position[k] = note_start
            + tick
                * crate::util::round_away_f64(
                    (crate::util::round_away_f64(timed[k].start * VSM_RATE) / VSM_RATE
                        - note_start)
                        / tick,
                );
    }
    for (n, note) in notes.iter().enumerate() {
        let Some(ticks) = &note.phoneme_ticks else {
            continue;
        };
        let mut owned: Vec<usize> = Vec::new();
        for (k, phoneme) in timed.iter().enumerate() {
            if phoneme.note == n as i32 {
                owned.push(k);
            }
        }
        let note_start = note.start;
        let tick_of = |time: f64| crate::util::round_away_f64((time - note_start) / tick);
        let floor_of = |time: f64| ((time - note_start) / tick + 1e-9).floor();
        for (j, slot) in ticks.iter().enumerate() {
            let Some(t) = *slot else {
                continue;
            };
            let k = owned[j];
            let mut lo = (tick_of(position[k]) - 120.0).max(tick_of(0.0));
            let mut hi = tick_of(position[k]) + 120.0;
            if k > 0 {
                lo = lo.max(tick_of(position[k - 1]).max(floor_of(result[k - 1].start)) + 10.0);
            }
            if k + 1 < timed.len() {
                hi = hi.min(tick_of(position[k + 1]).min(floor_of(result[k + 1].start)) - 10.0);
            }
            let start = note_start + (t as f64).clamp(lo.min(hi), hi) * tick;
            result[k].start = start;
            if k > 0 {
                result[k - 1].end = start;
            }
        }
    }
    result
}

/// One contiguous synthesis section (split at long silence gaps).
#[derive(Clone, Debug)]
pub struct Section {
    pub origin: f64,
    pub phonemes: Vec<V6Phoneme>,
}

/// Splits timed phonemes into synthesis sections at long silences.
pub fn sections(timed: &[V6Phoneme]) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut current: Vec<V6Phoneme> = Vec::new();
    let mut origin = 0.0f64;
    for i in 0..timed.len() {
        let mut p = timed[i].clone();
        if p.name != "sil" || p.duration() <= 0.12 {
            let start = (p.start - origin).max(0.06);
            p.start = start;
            p.end -= origin;
            current.push(p);
            continue;
        }
        if i != 0 {
            let mut cut = p.clone();
            cut.start = p.start - origin;
            cut.end = p.start - origin + 0.06;
            current.push(cut);
            sections.push(Section {
                origin,
                phonemes: std::mem::take(&mut current),
            });
        }
        if i < timed.len() - 1 {
            origin = p.end - 0.06;
            p.start = 0.0;
            p.end = 0.06;
            current.push(p);
        }
    }
    if !current.is_empty() {
        sections.push(Section {
            origin,
            phonemes: current,
        });
    }
    sections
}
