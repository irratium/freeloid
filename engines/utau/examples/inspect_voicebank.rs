use freeloid_engine_utau::{
    install_zip, load_installed_voicebank,
    phonemizer::{PhonemeNote, Phonemizer},
    worldline::{ResampleRequest, resample},
};
use std::{error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or("Expected bank directory or ZIP")?);
    let output = PathBuf::from(args.next().ok_or("Expected output directory")?);
    std::fs::create_dir_all(&output)?;
    let bank = if input.is_file() {
        install_zip(&input, &output.join("installed"))?
    } else {
        load_installed_voicebank(&input)?
    };
    println!(
        "Indexed samples: {}; warnings: {}",
        bank.samples.len(),
        bank.info.warnings.len()
    );
    for warning in bank.info.warnings.iter().take(5) {
        println!("{warning}");
    }
    let mut decoded = 0;
    for oto in &bank.samples {
        match bank.decode(oto) {
            Ok(_) => decoded += 1,
            Err(error) => eprintln!("Decode error: {error}"),
        }
    }
    println!("Decoded samples: {decoded}/{}", bank.samples.len());
    let kind = bank
        .info
        .default_phonemizer
        .as_deref()
        .and_then(Phonemizer::from_id)
        .unwrap_or(Phonemizer::Default);
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(output.join("voice-check.wav"), spec)?;
    for lyric in ["a", "か", "i", "な", "u"] {
        let note = PhonemeNote {
            lyric,
            tone: 60,
            tone_shift: 0,
            alternate: None,
            color: "",
        };
        let alias = kind.process(note, None, Some(&bank));
        let oto = bank
            .mapped_oto(&alias, 60, "")
            .ok_or_else(|| format!("Missing alias: {lyric} -> {alias}"))?;
        let sample = bank.decode(oto)?;
        let rendered = resample(
            &sample,
            &ResampleRequest {
                tone: 60.0,
                tempo: 120.0,
                velocity: 100,
                volume: 100.0,
                direct: false,
                gender_curve: &[],
                tension_curve: &[],
                breathiness_curve: &[],
                voicing_curve: &[],
                flags: &[],
                offset_ms: sample.offset_ms,
                cutoff_ms: sample.cutoff_ms,
                consonant_ms: sample.consonant_ms,
                duration_ms: 650.0,
                pitch_cents: &[0.0; 150],
            },
        )
        .map_err(std::io::Error::other)?;
        let peak = rendered
            .iter()
            .fold(0.0_f32, |peak, value| peak.max(value.abs()));
        let rms = (rendered
            .iter()
            .map(|value| f64::from(*value).powi(2))
            .sum::<f64>()
            / rendered.len().max(1) as f64)
            .sqrt();
        println!(
            "{lyric} -> {alias}: frames={}, peak={peak:.5}, rms={rms:.5}",
            rendered.len()
        );
        if peak < 0.0001 || rendered.iter().any(|value| !value.is_finite()) {
            return Err(format!("Silent or invalid render: {lyric}").into());
        }
        for (index, value) in rendered.iter().enumerate() {
            let fade = (index as f32 / 441.0).min(1.0)
                * ((rendered.len() - index) as f32 / 441.0).min(1.0);
            writer.write_sample((value * fade * 32767.0).clamp(-32768.0, 32767.0) as i16)?;
        }
        for _ in 0..4410 {
            writer.write_sample(0_i16)?;
        }
    }
    writer.finalize()?;
    println!("Saved {}", output.join("voice-check.wav").display());
    Ok(())
}
