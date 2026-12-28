use super::*;
use crate::tr;
use std::{fs::File, io::Cursor};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    errors::Error as SymphoniaError,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

struct DecodedAudio {
    channels: usize,
    sample_rate: u32,
    samples: Vec<f32>,
}

pub(crate) fn inspect_audio(path: &Path) -> Result<(f64, Vec<[f32; 2]>), String> {
    let decoded = decode_audio(path)?;
    let channels = decoded.channels.max(1);
    let values = decoded.samples;
    let frames: Vec<[f32; 2]> = values
        .chunks(channels)
        .map(|frame| {
            let min = frame.iter().copied().fold(f32::INFINITY, f32::min);
            let max = frame.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            [min, max]
        })
        .collect();
    if frames.is_empty() {
        return Err(tr!("audio.no_samples", "Audio file contains no samples"));
    }
    let waveform = (0..2048)
        .map(|bin| {
            let start = bin * frames.len() / 2048;
            let end = ((bin + 1) * frames.len() / 2048)
                .max(start + 1)
                .min(frames.len());
            frames[start..end]
                .iter()
                .fold([f32::INFINITY, f32::NEG_INFINITY], |[min, max], frame| {
                    [min.min(frame[0]), max.max(frame[1])]
                })
        })
        .collect();
    Ok((
        frames.len() as f64 * 1000. / decoded.sample_rate as f64,
        waveform,
    ))
}

pub(super) fn load_audio_clip(
    part: &AudioPart,
    output_rate: u32,
    axis: &TimeAxis,
) -> Result<Option<AudioClip>, String> {
    let path = Path::new(&part.path);
    let decoded = decode_audio(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let channels = decoded.channels.max(1);
    let source: Vec<[f32; 2]> = decoded
        .samples
        .chunks(channels)
        .map(|frame| {
            if frame.len() == 1 {
                [frame[0], frame[0]]
            } else {
                [frame[0], frame[1]]
            }
        })
        .collect();
    let start = (part.source_offset_ms * decoded.sample_rate as f64 / 1000.)
        .round()
        .max(0.) as usize;
    let end = source.len().saturating_sub(
        (part.trim_end_ms * decoded.sample_rate as f64 / 1000.)
            .round()
            .max(0.) as usize,
    );
    if start >= end {
        return Ok(None);
    }
    let samples: Vec<_> = source[start..end].to_vec();
    let fade_in_frames = (axis.elapsed(
        part.position,
        part.position.saturating_add(part.fade_in.max(0)),
    ) as f64
        * output_rate as f64
        / 1000.)
        .round()
        .max(0.) as u64;
    let end_tick = part.end();
    let fade_out_frames = (axis.elapsed(end_tick.saturating_sub(part.fade_out.max(0)), end_tick)
        as f64
        * output_rate as f64
        / 1000.)
        .round()
        .max(0.) as u64;
    Ok(Some(AudioClip {
        samples: samples.into(),
        sample_rate: decoded.sample_rate,
        fade_in_frames,
        fade_out_frames,
    }))
}

fn decode_audio(path: &Path) -> Result<DecodedAudio, String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if ["wav", "wave"]
        .iter()
        .any(|item| extension.eq_ignore_ascii_case(item))
    {
        return decode_wav(std::fs::read(path).map_err(|error| error.to_string())?);
    }
    decode_symphonia(path, extension)
}

fn decode_wav(bytes: Vec<u8>) -> Result<DecodedAudio, String> {
    let mut reader =
        hound::WavReader::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|sample| sample.map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            let scale = (1_i64 << spec.bits_per_sample.saturating_sub(1).min(31)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| {
                    sample
                        .map(|value| value as f32 / scale)
                        .map_err(|error| error.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    Ok(DecodedAudio {
        channels: usize::from(spec.channels).max(1),
        sample_rate: spec.sample_rate,
        samples,
    })
}

fn decode_symphonia(path: &Path, extension: &str) -> Result<DecodedAudio, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if !extension.is_empty() {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| {
            tr!(
                "audio.probe_failed",
                "Could not probe audio: {error}",
                error = error
            )
        })?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| {
            tr!("audio.no_audio_track", "Audio file contains no audio track")
        })?;
    let track_id = track.id;
    let codec_params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| {
            tr!(
                "audio.no_codec_params",
                "Audio track has no codec parameters"
            )
        })?;
    let sample_rate = codec_params
        .sample_rate
        .ok_or_else(|| tr!("audio.no_sample_rate", "Audio track has no sample rate"))?;
    let channels = codec_params
        .channels
        .as_ref()
        .ok_or_else(|| {
            tr!(
                "audio.no_channel_layout",
                "Audio track has no channel layout"
            )
        })?
        .count()
        .max(1);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
        .map_err(|error| {
            tr!(
                "audio.decoder_failed",
                "Could not create audio decoder: {error}",
                error = error
            )
        })?;
    let mut samples = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::IoError(error)) => {
                return Err(tr!(
                    "audio.read_failed",
                    "Could not read audio: {error}",
                    error = error
                ));
            }
            Err(error) => {
                return Err(tr!(
                    "audio.read_packet_failed",
                    "Could not read audio packet: {error}",
                    error = error
                ));
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => {
                let mut buffer = vec![0.0; audio.samples_interleaved()];
                audio.copy_to_slice_interleaved(&mut buffer);
                samples.extend(buffer);
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => {
                return Err(tr!(
                    "audio.decode_packet_failed",
                    "Could not decode audio packet: {error}",
                    error = error
                ));
            }
        }
    }
    if samples.is_empty() {
        return Err(tr!("audio.no_samples", "Audio file contains no samples"));
    }
    Ok(DecodedAudio {
        channels,
        sample_rate,
        samples,
    })
}
