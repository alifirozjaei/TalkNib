//! Microphone capture for TalkNib.
//!
//! * Enumeration and selection of input devices through `cpal`.
//! * Conversion of any input sample format to mono `f32`.
//! * Resampling to 16 kHz with `rubato` when the device runs at another rate.
//! * Bounded buffers everywhere: the real-time callback never blocks and never
//!   allocates unbounded memory; when a buffer is full the callback drops the
//!   chunk and counts it in [`CaptureStats::dropped_chunks`].
//! * Device errors and disconnection are reported as [`AudioEvent::Disconnected`].
//!
//! The audio callback only converts and enqueues. Resampling and chunking run on
//! a dedicated processing thread, so the UI thread is never involved.

mod capture;
#[cfg(target_os = "macos")]
mod microphone;
#[cfg(target_os = "macos")]
pub use microphone::{ensure_microphone_access, microphone_status};
pub mod resampler;

pub use capture::{AudioCapture, CaptureOptions, input_devices};
pub use resampler::{StreamResampler, resample_mono};

/// Sample rate of audio delivered to ASR engines.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Default chunk size delivered to consumers: 100 ms at 16 kHz.
pub const DEFAULT_CHUNK_SAMPLES: usize = 1600;

/// Description of an audio input device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    /// Stable device identifier (serialize with `Display`, pass back as `CaptureOptions::device_id`).
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// Sample rate of the device's default input configuration (0 when unknown).
    pub default_sample_rate: u32,
    /// Channel count of the device's default input configuration (0 when unknown).
    pub default_channels: u16,
}

/// Something the capture pipeline reports to its consumer.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioEvent {
    /// 16 kHz mono `f32` audio in `[-1.0, 1.0]`.
    Chunk(Vec<f32>),
    /// The device was disconnected or the stream failed. Capture has stopped and
    /// no events follow. `AudioEvent::Chunk` events already queued before this
    /// event remain valid audio.
    Disconnected(AudioError),
}

/// Statistics of one capture, returned by [`AudioCapture::stop`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// Sample rate of the opened input stream.
    pub input_rate: u32,
    /// Channel count of the opened input stream.
    pub input_channels: u16,
    /// 16 kHz samples delivered as [`AudioEvent::Chunk`]s.
    pub samples_captured: u64,
    /// Callback chunks dropped because the bounded buffer was full.
    pub dropped_chunks: u64,
    /// Duration of the delivered audio in milliseconds.
    pub duration_ms: u64,
}

/// Errors of the audio subsystem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    #[error("no audio input device is available")]
    NoInputDevice,
    #[error("audio input device not found: {0}")]
    DeviceNotFound(String),
    #[error("the input device's sample format is not supported: {0}")]
    UnsupportedSampleFormat(String),
    #[error("audio backend error: {0}")]
    Backend(String),
    #[error("audio stream error: {0}")]
    Stream(String),
    #[error("resampling error: {0}")]
    Resample(String),
    #[error("audio capture thread stopped unexpectedly")]
    CaptureStopped,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_chunk_is_100_ms() {
        assert_eq!(
            DEFAULT_CHUNK_SAMPLES as u32 * 1000 / TARGET_SAMPLE_RATE,
            100
        );
    }
}
