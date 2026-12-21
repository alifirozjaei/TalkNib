//! Sample-rate conversion to the 16 kHz mono format ASR engines expect.
//!
//! `StreamResampler` keeps its input FIFO and scratch buffers between calls so
//! the audio processing thread does not allocate per chunk.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, WindowFunction};

use crate::AudioError;

/// Fixed input chunk size (frames) of the sinc resampler.
const CHUNK_FRAMES: usize = 1024;

/// Maximum relative ratio adjustment allowed (no dynamic adjustment is used).
const MAX_RATIO_RELATIVE: f64 = 1.1;

/// Streaming mono resampler from `input_rate` to `output_rate`.
pub struct StreamResampler {
    output_rate: u32,
    inner: Option<Async<f32>>,
    input: Vec<f32>,
    scratch: Vec<f32>,
}

impl StreamResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Result<Self, AudioError> {
        if input_rate == 0 || output_rate == 0 {
            return Err(AudioError::Resample(format!(
                "invalid sample rate: {input_rate} -> {output_rate}"
            )));
        }
        let inner = if input_rate == output_rate {
            None
        } else {
            let ratio = output_rate as f64 / input_rate as f64;
            let parameters = SincInterpolationParameters::new(256, WindowFunction::BlackmanHarris2);
            let resampler = Async::<f32>::new_sinc(
                ratio,
                MAX_RATIO_RELATIVE,
                &parameters,
                CHUNK_FRAMES,
                1,
                FixedAsync::Input,
            )
            .map_err(|e| AudioError::Resample(e.to_string()))?;
            Some(resampler)
        };
        let scratch_len = inner.as_ref().map(|r| r.output_frames_max()).unwrap_or(0);
        Ok(Self {
            output_rate,
            inner,
            input: Vec::with_capacity(CHUNK_FRAMES * 2),
            scratch: vec![0.0; scratch_len],
        })
    }

    pub fn input_rate_len_hint(&self) -> usize {
        self.input.len()
    }

    pub fn output_rate(&self) -> u32 {
        self.output_rate
    }

    /// Feed mono samples at the input rate and append converted samples to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<(), AudioError> {
        if self.inner.is_none() {
            out.extend_from_slice(samples);
            return Ok(());
        }
        self.input.extend_from_slice(samples);
        while let Some(resampler) = self.inner.as_mut() {
            let needed = resampler.input_frames_next();
            if self.input.len() < needed {
                break;
            }
            process_one(resampler, &mut self.input, &mut self.scratch, needed, out)?;
            self.input.drain(..needed);
        }
        Ok(())
    }

    /// Flush buffered input. A trailing partial chunk is zero-padded to the
    /// resampler's chunk size so the last few milliseconds are not lost; the
    /// padding adds at most `CHUNK_FRAMES` input samples of trailing silence
    /// (about 21 ms at 48 kHz).
    pub fn flush(&mut self, out: &mut Vec<f32>) -> Result<(), AudioError> {
        let Some(resampler) = self.inner.as_mut() else {
            return Ok(());
        };
        if self.input.is_empty() {
            return Ok(());
        }
        let needed = resampler.input_frames_next();
        self.input.resize(needed, 0.0);
        process_one(resampler, &mut self.input, &mut self.scratch, needed, out)?;
        self.input.clear();
        Ok(())
    }
}

/// Process exactly `frames_in` buffered input frames and append the output.
fn process_one(
    resampler: &mut Async<f32>,
    input: &mut [f32],
    scratch: &mut [f32],
    frames_in: usize,
    out: &mut Vec<f32>,
) -> Result<(), AudioError> {
    let input_adapter = InterleavedSlice::new(&input[..frames_in], 1, frames_in)
        .map_err(|e| AudioError::Resample(e.to_string()))?;
    let capacity = scratch.len();
    let mut output_adapter = InterleavedSlice::new_mut(scratch, 1, capacity)
        .map_err(|e| AudioError::Resample(e.to_string()))?;
    let indexing = Indexing::new();
    let (_read, written) = resampler
        .process_into_buffer(&input_adapter, &mut output_adapter, Some(&indexing))
        .map_err(|e| AudioError::Resample(e.to_string()))?;
    out.extend_from_slice(&scratch[..written]);
    Ok(())
}

/// Resample a complete mono buffer from `from_rate` to `to_rate`.
///
/// Used for WAV fixtures, tests and the prototype's file input; live capture
/// uses [`StreamResampler`] directly.
pub fn resample_mono(
    samples: &[f32],
    from_rate: u32,
    to_rate: u32,
) -> Result<Vec<f32>, AudioError> {
    if from_rate == to_rate {
        return Ok(samples.to_vec());
    }
    let mut resampler = StreamResampler::new(from_rate, to_rate)?;
    let mut out = Vec::with_capacity(
        (samples.len() as u64 * to_rate as u64 / from_rate as u64) as usize + 64,
    );
    resampler.push(samples, &mut out)?;
    resampler.flush(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq_hz: f32, sample_rate: u32, seconds: f32) -> Vec<f32> {
        let n = (sample_rate as f32 * seconds) as usize;
        (0..n)
            .map(|i| {
                (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sample_rate as f32).sin() * 0.5
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn same_rate_is_passthrough() {
        let input: Vec<f32> = (0..100).map(|i| i as f32 / 100.0).collect();
        assert_eq!(resample_mono(&input, 16_000, 16_000).unwrap(), input);
    }

    #[test]
    fn downsampling_preserves_length_and_tone() {
        let input = sine(440.0, 48_000, 1.0);
        let output = resample_mono(&input, 48_000, 16_000).unwrap();
        // 1 s at 16 kHz, with a small allowance for the resampler's startup delay.
        assert!(
            (output.len() as i64 - 16_000).abs() <= 128,
            "len = {}",
            output.len()
        );
        // A 0.5-amplitude sine has RMS ~0.354.
        let level = rms(&output[2000..14_000]);
        assert!((level - 0.354).abs() < 0.05, "rms = {level}");
    }

    #[test]
    fn streaming_matches_chunk_independence() {
        // Feeding in small irregular chunks must give the same sample count as
        // feeding everything at once.
        let input = sine(300.0, 44_100, 0.75);
        let whole = resample_mono(&input, 44_100, 16_000).unwrap();
        let mut stream = StreamResampler::new(44_100, 16_000).unwrap();
        let mut chunked = Vec::new();
        for chunk in input.chunks(333) {
            stream.push(chunk, &mut chunked).unwrap();
        }
        stream.flush(&mut chunked).unwrap();
        assert!(
            (whole.len() as i64 - chunked.len() as i64).abs() <= 64,
            "whole = {}, chunked = {}",
            whole.len(),
            chunked.len()
        );
    }

    #[test]
    fn upsample_from_8k_works() {
        let input = sine(200.0, 8_000, 0.5);
        let output = resample_mono(&input, 8_000, 16_000).unwrap();
        // Flushing zero-pads the final partial input chunk (up to 1024 input
        // samples = 2048 output samples of trailing silence here), so the
        // result is never shorter than the tone and at most one chunk longer.
        assert!(
            output.len() >= 8_000 && output.len() <= 8_000 + 2 * CHUNK_FRAMES,
            "len = {}",
            output.len()
        );
    }

    #[test]
    fn invalid_rates_are_errors() {
        assert!(StreamResampler::new(0, 16_000).is_err());
    }
}
