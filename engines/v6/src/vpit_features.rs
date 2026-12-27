//! Feature construction for the pitch model (`VpitFeatures`, width 93).

use crate::error::Result;
use crate::json::Json;
use crate::model_file::{ModelFile, PhonemeTable};
use crate::networks::{native_math, GatedStack};
use crate::score_features;
use crate::types::V6Phoneme;

const ENCODER_KEY: &str = "6dbe9f75292d82b3cc6c57bd65089b20";
const NOTE_KEY: &str = "1dce9c8b2329f1cb9c73fd879bdeb54d";
const NOTE_CONFIG: &str = "5f6f2b54407c50ebf5343fcddbdb7c10";
const NOTE_HIDDEN: &str = "b8efaa0567206ae04ab50308481882b2";
const NOTE_BOTTLENECK: &str = "c1f0216d696655c00da1ce68cbc92033";
const W1: &str = "220316df91912792cb42bc663a8df636";
const B1: &str = "bf1fb08e8ffbab205dbb90120465e856";
const W2: &str = "7352c2e9486a73ce344f167dfad31876";
const B2: &str = "c968ce1719cfab911f40b224b5bb28df";
const STACK: &str = "9680b2b3ca5c84fcfbf088a3ead0ae22";
const CONFIG: &str = "a4ba655a061e6151f80574e6088492a0";
const BINS: &str = "903afc65900371c7521ac167421196a6";
const LOW: &str = "205192c4ec6717232a8e5e2515841a42";
const HIGH: &str = "f98f2b4f4eab060dad241d3e4fb1c4dc";

pub const WIDTH: usize = 93;

fn onset(phonemes: &[V6Phoneme], i: usize) -> f32 {
    let p = &phonemes[i];
    if p.name == "SIL" || p.name == "Sil" || p.name == "BR" || p.name == "Br" {
        return 1.0;
    }
    let prev_class = if i > 0 {
        score_features::phoneme_class(&phonemes[i - 1].name)
    } else {
        0
    };
    let cls = score_features::phoneme_class(&p.name);
    let voiced = cls == 2 || cls == 3 || cls == 7 || cls == 8;
    if i > 0
        && !(phonemes[i - 1].pitch < p.pitch + 50.0f32)
        && voiced
        && (2..=8).contains(&prev_class)
    {
        return 1.0;
    }
    if p.nucleus && p.name != "sil" {
        1.0
    } else {
        0.0
    }
}

fn encoder_phonemes(phonemes: &[V6Phoneme]) -> Vec<V6Phoneme> {
    let mut list: Vec<V6Phoneme> = score_features::breath_to_silence(phonemes)
        .into_iter()
        .filter(|p| p.name != "-")
        .collect();
    for i in 0..list.len().saturating_sub(1) {
        list[i].end = list[i + 1].start;
    }
    list.last_mut().unwrap().end = phonemes.last().unwrap().end;
    list
}

fn gaussian(pitch: f32, bins: usize, lo: f32, hi: f32, output: &mut [f32]) {
    for i in 0..bins {
        let d = i as f32 * (hi - lo) / bins as f32 + lo - pitch;
        output[i] = (-d * d / 20000.0f32).exp();
    }
}

pub struct VpitFeatures<'a> {
    encoder_doc: &'a Json,
    table: PhonemeTable,
    encoder: GatedStack,
    note_inputs: i32,
    note_hidden: i32,
    note_bottleneck: i32,
    bins: i32,
    lo: f32,
    hi: f32,
    w1: Vec<f32>,
    b1: Vec<f32>,
    w2: Vec<f32>,
    b2: Vec<f32>,
    note: GatedStack,
}

impl<'a> VpitFeatures<'a> {
    pub fn new(model: &'a Json) -> Result<Self> {
        let encoder_doc = model.get_property(ENCODER_KEY)?;
        let table = score_features::table(encoder_doc)?;
        let encoder = GatedStack::new(
            encoder_doc.get_property("c688ac0ef614fc2004874245946c9580")?,
            415,
            64,
            40,
        )?;
        let note_inputs = note_config(model, "3fecf2d78547692b4157889e04a498f0")?;
        let note_hidden = note_config(model, NOTE_HIDDEN)?;
        let note_bottleneck = note_config(model, NOTE_BOTTLENECK)?;
        let cfg = model.get_property(CONFIG)?;
        let bins = cfg.get_property(BINS)?.get_int32()?;
        let lo = cfg.get_property(LOW)?.get_single()?;
        let hi = cfg.get_property(HIGH)?.get_single()?;
        let note_section = model.get_property(NOTE_KEY)?;
        let w1 = ModelFile::floats(note_section.get_property(W1)?)?;
        let b1 = ModelFile::floats(note_section.get_property(B1)?)?;
        let w2 = ModelFile::floats(note_section.get_property(W2)?)?;
        let b2 = ModelFile::floats(note_section.get_property(B2)?)?;
        let note_outputs = note_config(model, "2aff5930df33d03ad1f33c3091886f13")?;
        let note = GatedStack::new(
            note_section.get_property(STACK)?,
            note_bottleneck + bins,
            64,
            note_outputs,
        )?;
        Ok(Self {
            encoder_doc,
            table,
            encoder,
            note_inputs,
            note_hidden,
            note_bottleneck,
            bins,
            lo,
            hi,
            w1,
            b1,
            w2,
            b2,
            note,
        })
    }

    fn encoder_rows(&self, phonemes: &[V6Phoneme], frames: &mut i32) -> Result<Vec<f32>> {
        let mut width = 0usize;
        let list = encoder_phonemes(phonemes);
        score_features::frame_rows(self.encoder_doc, &list, frames, &mut width)
    }

    pub fn rows(&self, phonemes: &[V6Phoneme], frames: &mut i32) -> Result<Vec<f32>> {
        let merged = score_features::breath_to_silence(phonemes);
        *frames = (merged.last().unwrap().end / score_features::PERIOD as f64) as i32;
        let frame_count = *frames as usize;
        let records = score_features::frame_records(&self.table, &merged, true);
        let mut pitch = vec![merged.last().unwrap().pitch; frame_count];
        let mut onsets = vec![0.0f32; frame_count];
        let mut first = 0i32;
        for i in 0..merged.len() {
            let last = ((merged[i].end / score_features::PERIOD as f64).ceil() as i32).min(*frames);
            let value = onset(&merged, i);
            for f in first..last {
                pitch[f as usize] = merged[i].pitch;
                onsets[f as usize] = value;
            }
            first = first.max(last);
        }
        let mut encoder_frames = 0i32;
        let encoder_in = self.encoder_rows(phonemes, &mut encoder_frames)?;
        let encoded = self.encoder.run_aligned(&encoder_in, encoder_frames);
        let note_width = (self.note_bottleneck + self.bins) as usize;
        let mut note_in = vec![0.0f32; frame_count * note_width];
        let mut h = vec![0.0f32; self.note_hidden as usize];
        for f in 0..frame_count {
            h.copy_from_slice(&self.b1);
            native_math::mat_vec(
                &self.w1,
                self.note_hidden as usize,
                self.note_inputs as usize,
                &encoded[f * 40..f * 40 + self.note_inputs as usize],
                &mut h,
            );
            for v in h.iter_mut() {
                *v = v.tanh();
            }
            let g = &mut note_in[f * note_width..f * note_width + self.note_bottleneck as usize];
            g.copy_from_slice(&self.b2);
            native_math::mat_vec(
                &self.w2,
                self.note_bottleneck as usize,
                self.note_hidden as usize,
                &h,
                g,
            );
            for v in g.iter_mut() {
                *v = v.tanh();
            }
            let gauss =
                &mut note_in[f * note_width + self.note_bottleneck as usize..(f + 1) * note_width];
            gaussian(pitch[f], self.bins as usize, self.lo, self.hi, gauss);
            for v in gauss.iter_mut() {
                *v *= onsets[f];
            }
        }
        let note_out = self.note.run_aligned(&note_in, *frames);
        const OUTPUTS: usize = WIDTH - 29;
        let mut result = vec![0.0f32; frame_count * WIDTH];
        const CTX0: [usize; 11] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 9];
        const RECORD: usize = score_features::RECORD_WIDTH;
        for f in 0..frame_count {
            let o = f * WIDTH;
            let r = f * 3 * RECORD;
            result[o] = pitch[f];
            result[o + 1] = onsets[f];
            for k in 0..11 {
                result[o + 2 + k] = records[r + CTX0[k]];
            }
            for k in 0..8 {
                result[o + 13 + k] = records[r + RECORD + k];
            }
            for k in 0..8 {
                result[o + 21 + k] = records[r + 2 * RECORD + k];
            }
            result[o + 29..o + 29 + OUTPUTS]
                .copy_from_slice(&note_out[f * OUTPUTS..(f + 1) * OUTPUTS]);
        }
        Ok(result)
    }
}

fn note_config(model: &Json, key: &str) -> Result<i32> {
    model
        .get_property(NOTE_KEY)?
        .get_property(NOTE_CONFIG)?
        .get_property(key)?
        .get_int32()
}
