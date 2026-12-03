use std::path::{Path, PathBuf};

pub fn trim_long_silence_wav(wav_path: &Path) -> Option<PathBuf> {
    let mut reader = hound::WavReader::open(wav_path).ok()?;
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16 {
        return None;
    }
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    let frame_len = ((spec.sample_rate as usize) * (spec.channels as usize) / 10).max(1);
    if samples.len() < frame_len * 50 {
        return None;
    }
    let threshold = 180.0f64;
    let max_silent_frames = 8usize;
    let mut out_samples = Vec::with_capacity(samples.len());
    let mut silent_run = 0usize;

    for frame in samples.chunks(frame_len) {
        let mean_abs = frame.iter().map(|&s| (s as f64).abs()).sum::<f64>() / (frame.len() as f64);
        if mean_abs < threshold {
            silent_run += 1;
            if silent_run <= max_silent_frames {
                out_samples.extend_from_slice(frame);
            }
        } else {
            silent_run = 0;
            out_samples.extend_from_slice(frame);
        }
    }

    if out_samples.is_empty() || out_samples.len() >= (samples.len() * 9) / 10 {
        return None;
    }

    let trimmed_path = wav_path.with_extension("trimmed_vad.wav");
    let mut writer = hound::WavWriter::create(&trimmed_path, spec).ok()?;
    for s in out_samples {
        writer.write_sample(s).ok()?;
    }
    writer.finalize().ok()?;
    Some(trimmed_path)
}