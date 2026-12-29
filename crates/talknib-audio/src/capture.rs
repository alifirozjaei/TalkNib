//! Device enumeration and the threaded capture pipeline.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Data, DeviceId, SampleFormat, StreamConfig};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};

use crate::resampler::StreamResampler;
use crate::{
    AudioError, AudioEvent, CaptureStats, DEFAULT_CHUNK_SAMPLES, InputDeviceInfo,
    TARGET_SAMPLE_RATE,
};

/// Capacity of the raw (device-rate) and output (16 kHz) bounded queues.
/// 64 chunks is several seconds of audio: enough to absorb scheduling jitter,
/// small enough that a stalled consumer cannot grow memory without bound.
const QUEUE_CHUNKS: usize = 64;

/// Options for [`AudioCapture::start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Device id from [`InputDeviceInfo::id`]; `None` selects the system default.
    pub device_id: Option<String>,
    /// Number of 16 kHz samples per delivered chunk. Defaults to 100 ms.
    pub chunk_samples: usize,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            device_id: None,
            chunk_samples: DEFAULT_CHUNK_SAMPLES,
        }
    }
}

/// List the available audio input devices.
///
/// On macOS the first call may trigger the system microphone permission prompt;
/// until permission is granted the list can be empty or contain devices that
/// fail to open.
pub fn input_devices() -> Result<Vec<InputDeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok());
    let devices = host
        .input_devices()
        .map_err(|e| AudioError::Backend(e.to_string()))?;
    let mut out = Vec::new();
    for device in devices {
        let Ok(id) = device.id() else { continue };
        #[cfg(windows)]
        let name = device
            .description()
            .map(|d| d.to_string())
            .unwrap_or_else(|_| format!("Microphone ({id})"));
        #[cfg(not(windows))]
        let Ok(name) = device.description().map(|d| d.to_string()) else {
            continue;
        };
        let config = device.default_input_config().ok();
        out.push(InputDeviceInfo {
            is_default: default_id.as_ref() == Some(&id),
            id: id.to_string(),
            name,
            default_sample_rate: config.as_ref().map(|c| c.sample_rate()).unwrap_or(0),
            default_channels: config.map(|c| c.channels()).unwrap_or(0),
        });
    }
    Ok(out)
}

/// A running capture. Audio arrives on [`AudioCapture::events`]; dropping or
/// calling [`AudioCapture::stop`] shuts the stream down gracefully.
pub struct AudioCapture {
    events: Receiver<AudioEvent>,
    stop_tx: Option<Sender<()>>,
    stream_thread: Option<JoinHandle<()>>,
    process_thread: Option<JoinHandle<CaptureStats>>,
    stats: Option<CaptureStats>,
}

impl AudioCapture {
    /// Open the selected (or default) input device and start capturing 16 kHz
    /// mono audio. Returns once the stream is running; the first
    /// [`AudioEvent::Chunk`] arrives after at most one chunk length plus
    /// resampler latency.
    pub fn start(options: CaptureOptions) -> Result<Self, AudioError> {
        let chunk_samples = options.chunk_samples.clamp(160, 16_000);
        let (out_tx, out_rx) = bounded::<AudioEvent>(QUEUE_CHUNKS);
        let (raw_tx, raw_rx) = bounded::<Vec<f32>>(QUEUE_CHUNKS);
        let (ready_tx, ready_rx) = bounded::<Result<StreamFormat, AudioError>>(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let (err_tx, err_rx) = unbounded::<AudioError>();
        let dropped = Arc::new(AtomicU64::new(0));

        let requested_device = options.device_id.clone();
        let dropped_cb = Arc::clone(&dropped);
        let err_cb_tx = err_tx.clone();
        let stop_cb_tx = stop_tx.clone();

        let stream_thread = thread::Builder::new()
            .name("talknib-audio-stream".to_string())
            .spawn(move || {
                match build_stream(
                    requested_device.as_deref(),
                    raw_tx,
                    err_cb_tx,
                    stop_cb_tx,
                    dropped_cb,
                ) {
                    Ok((format, stream)) => {
                        let _ = ready_tx.send(Ok(format));
                        // Block until stop is requested or the error callback
                        // signals that the stream died. Dropping the stream here
                        // closes the raw queue and lets the processing thread
                        // flush and exit.
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| AudioError::Backend(format!("cannot spawn stream thread: {e}")))?;

        let format = match ready_rx.recv() {
            Ok(Ok(format)) => format,
            Ok(Err(e)) => {
                let _ = stream_thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = stream_thread.join();
                return Err(AudioError::Backend(
                    "stream thread exited before reporting readiness".to_string(),
                ));
            }
        };

        let dropped_proc = Arc::clone(&dropped);
        let process_thread = match thread::Builder::new()
            .name("talknib-audio-process".to_string())
            .spawn(move || {
                process_audio(raw_rx, out_tx, err_rx, format, chunk_samples, dropped_proc)
            }) {
            Ok(handle) => handle,
            Err(e) => {
                let _ = stop_tx.send(());
                let _ = stream_thread.join();
                return Err(AudioError::Backend(format!(
                    "cannot spawn processing thread: {e}"
                )));
            }
        };

        Ok(Self {
            events: out_rx,
            stop_tx: Some(stop_tx),
            stream_thread: Some(stream_thread),
            process_thread: Some(process_thread),
            stats: None,
        })
    }

    /// Receiver of captured audio. Chunks queued before `stop` can still be
    /// drained after `stop` returns.
    pub fn events(&self) -> Receiver<AudioEvent> {
        self.events.clone()
    }

    /// Stop capture gracefully: closes the input stream, flushes buffered audio
    /// and returns capture statistics.
    pub fn stop(mut self) -> Result<CaptureStats, AudioError> {
        self.shutdown().ok_or(AudioError::CaptureStopped)
    }

    fn shutdown(&mut self) -> Option<CaptureStats> {
        if let Some(stats) = self.stats {
            return Some(stats);
        }
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
        if let Some(handle) = self.stream_thread.take() {
            let _ = handle.join();
        }
        let stats = self
            .process_thread
            .take()
            .and_then(|handle| handle.join().ok());
        self.stats = stats;
        stats
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[derive(Debug, Clone, Copy)]
struct StreamFormat {
    sample_rate: u32,
    channels: u16,
    sample_format: SampleFormat,
}

fn build_stream(
    device_id: Option<&str>,
    raw_tx: Sender<Vec<f32>>,
    err_tx: Sender<AudioError>,
    stop_tx: Sender<()>,
    dropped: Arc<AtomicU64>,
) -> Result<(StreamFormat, cpal::Stream), AudioError> {
    let host = cpal::default_host();
    let device = match device_id {
        Some(id) => {
            let parsed =
                DeviceId::from_str(id).map_err(|_| AudioError::DeviceNotFound(id.to_string()))?;
            host.device_by_id(&parsed)
                .ok_or_else(|| AudioError::DeviceNotFound(id.to_string()))?
        }
        None => host
            .default_input_device()
            .ok_or(AudioError::NoInputDevice)?,
    };

    let supported = device
        .default_input_config()
        .map_err(|e| AudioError::Backend(format!("default input configuration: {e}")))?;
    let format = StreamFormat {
        sample_rate: supported.sample_rate(),
        channels: supported.channels(),
        sample_format: supported.sample_format(),
    };
    if !is_supported_sample_format(format.sample_format) {
        return Err(AudioError::UnsupportedSampleFormat(format!(
            "{:?}",
            format.sample_format
        )));
    }
    let config: StreamConfig = supported.config();
    let channels = format.channels.max(1) as usize;

    let data_callback = move |data: &Data, _info: &cpal::InputCallbackInfo| {
        let Some(mono) = convert_to_mono(data, channels) else {
            return;
        };
        if mono.is_empty() {
            return;
        }
        // Never block the real-time callback: if the queue is full the chunk is
        // dropped and counted.
        if raw_tx.try_send(mono).is_err() {
            dropped.fetch_add(1, Ordering::Relaxed);
        }
    };
    let error_callback = move |err: cpal::Error| report_stream_error(err, &err_tx, &stop_tx);

    let stream = device
        .build_input_stream_raw(
            config,
            format.sample_format,
            data_callback,
            error_callback,
            None,
        )
        .map_err(|e| AudioError::Backend(format!("cannot open input stream: {e}")))?;
    stream
        .play()
        .map_err(|e| AudioError::Backend(format!("cannot start input stream: {e}")))?;
    Ok((format, stream))
}

fn report_stream_error(err: cpal::Error, err_tx: &Sender<AudioError>, stop_tx: &Sender<()>) {
    // WASAPI can flag a discontinuity at startup and keep delivering packets.
    // A denied scheduling priority boost also leaves capture running.
    #[cfg(windows)]
    if matches!(
        err.kind(),
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
    ) {
        return;
    }
    // Report first so the processing thread can emit Disconnected after draining.
    let _ = err_tx.send(AudioError::Stream(err.to_string()));
    let _ = stop_tx.try_send(());
}

fn is_supported_sample_format(format: SampleFormat) -> bool {
    #[cfg(windows)]
    if format == SampleFormat::I24 {
        return true;
    }
    matches!(
        format,
        SampleFormat::I8
            | SampleFormat::I16
            | SampleFormat::I32
            | SampleFormat::I64
            | SampleFormat::U8
            | SampleFormat::U16
            | SampleFormat::U32
            | SampleFormat::U64
            | SampleFormat::F32
            | SampleFormat::F64
    )
}

fn convert_to_mono(data: &Data, channels: usize) -> Option<Vec<f32>> {
    macro_rules! mono {
        ($ty:ty) => {
            data.as_slice::<$ty>()
                .map(|samples| to_mono(samples, channels))
        };
    }
    match data.sample_format() {
        SampleFormat::I8 => mono!(i8),
        SampleFormat::I16 => mono!(i16),
        #[cfg(windows)]
        SampleFormat::I24 => mono!(cpal::I24),
        SampleFormat::I32 => mono!(i32),
        SampleFormat::I64 => mono!(i64),
        SampleFormat::U8 => mono!(u8),
        SampleFormat::U16 => mono!(u16),
        SampleFormat::U32 => mono!(u32),
        SampleFormat::U64 => mono!(u64),
        SampleFormat::F32 => mono!(f32),
        SampleFormat::F64 => mono!(f64),
        _ => None,
    }
}

fn to_mono<T>(samples: &[T], channels: usize) -> Vec<f32>
where
    T: cpal::Sample + cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    if channels <= 1 {
        return samples.iter().map(|s| s.to_sample::<f32>()).collect();
    }
    let frames = samples.len() / channels;
    let mut out = Vec::with_capacity(frames);
    for frame in samples.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|s| s.to_sample::<f32>()).sum();
        out.push(sum / channels as f32);
    }
    out
}

/// Processing thread: convert device-rate mono chunks to 16 kHz and emit fixed
/// size chunks. Runs until the raw queue closes (stream dropped), then flushes.
fn process_audio(
    raw_rx: Receiver<Vec<f32>>,
    out_tx: Sender<AudioEvent>,
    err_rx: Receiver<AudioError>,
    format: StreamFormat,
    chunk_samples: usize,
    dropped: Arc<AtomicU64>,
) -> CaptureStats {
    let mut total_out: u64 = 0;
    let mut pending: Vec<f32> = Vec::with_capacity(chunk_samples * 2);
    let mut resampler = match StreamResampler::new(format.sample_rate, TARGET_SAMPLE_RATE) {
        Ok(resampler) => resampler,
        Err(e) => {
            let _ = out_tx.send(AudioEvent::Disconnected(e));
            return CaptureStats {
                input_rate: format.sample_rate,
                input_channels: format.channels,
                dropped_chunks: dropped.load(Ordering::Relaxed),
                ..Default::default()
            };
        }
    };
    let mut scratch: Vec<f32> = Vec::new();
    let mut consumer_alive = true;
    let mut failure: Option<AudioError> = None;

    while let Ok(raw) = raw_rx.recv() {
        if !consumer_alive {
            continue;
        }
        scratch.clear();
        if let Err(e) = resampler.push(&raw, &mut scratch) {
            failure = Some(e);
            break;
        }
        pending.extend_from_slice(&scratch);
        if !emit_chunks(&mut pending, chunk_samples, &out_tx, &mut total_out, false) {
            consumer_alive = false;
        }
    }

    if consumer_alive && failure.is_none() {
        scratch.clear();
        match resampler.flush(&mut scratch) {
            Ok(()) => {
                pending.extend_from_slice(&scratch);
                let _ = emit_chunks(&mut pending, chunk_samples, &out_tx, &mut total_out, true);
            }
            Err(e) => failure = Some(e),
        }
    }

    if let Some(e) = failure {
        let _ = out_tx.send(AudioEvent::Disconnected(e));
    } else if let Ok(e) = err_rx.try_recv() {
        // The stream reported an error (e.g. device disconnected). Send any
        // queued chunks before the terminal event so no audio is lost.
        let _ = out_tx.send(AudioEvent::Disconnected(e));
    }

    CaptureStats {
        input_rate: format.sample_rate,
        input_channels: format.channels,
        samples_captured: total_out,
        dropped_chunks: dropped.load(Ordering::Relaxed),
        duration_ms: total_out * 1000 / u64::from(TARGET_SAMPLE_RATE),
    }
}

fn emit_chunks(
    pending: &mut Vec<f32>,
    chunk_samples: usize,
    out_tx: &Sender<AudioEvent>,
    total_out: &mut u64,
    include_remainder: bool,
) -> bool {
    while pending.len() >= chunk_samples {
        let chunk: Vec<f32> = pending.drain(..chunk_samples).collect();
        *total_out += chunk.len() as u64;
        if out_tx.send(AudioEvent::Chunk(chunk)).is_err() {
            return false;
        }
    }
    if include_remainder && !pending.is_empty() {
        let chunk = std::mem::take(pending);
        *total_out += chunk.len() as u64;
        if out_tx.send(AudioEvent::Chunk(chunk)).is_err() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn wasapi_glitches_keep_capture_alive_until_device_loss() {
        let (errors, reported) = unbounded();
        let (stop, stopped) = bounded(1);
        for kind in [cpal::ErrorKind::Xrun, cpal::ErrorKind::RealtimeDenied] {
            report_stream_error(kind.into(), &errors, &stop);
            assert!(reported.is_empty());
            assert!(stopped.is_empty());
        }
        report_stream_error(cpal::ErrorKind::DeviceNotAvailable.into(), &errors, &stop);
        assert!(matches!(reported.try_recv(), Ok(AudioError::Stream(_))));
        assert_eq!(stopped.try_recv(), Ok(()));
    }

    #[cfg(windows)]
    #[test]
    fn wasapi_pcm24_scales_to_mono() {
        assert!(is_supported_sample_format(SampleFormat::I24));
        let half = cpal::I24::new(1 << 22).unwrap();
        let samples = [-half, half, half, half];
        let mono = to_mono(&samples, 2);
        assert_eq!(mono, [0.0, 0.5]);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a Windows microphone and desktop microphone access"]
    fn wasapi_default_and_selected_microphone() {
        let default = input_devices()
            .unwrap()
            .into_iter()
            .find(|device| device.is_default)
            .expect("missing default microphone in device list");
        for device_id in [None, Some(default.id)] {
            let capture = AudioCapture::start(CaptureOptions {
                device_id,
                ..Default::default()
            })
            .unwrap();
            let events = capture.events();
            for _ in 0..20 {
                match events
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap()
                {
                    AudioEvent::Chunk(samples) => {
                        assert_eq!(samples.len(), DEFAULT_CHUNK_SAMPLES);
                        assert!(samples.iter().all(|s| s.is_finite()));
                    }
                    AudioEvent::Disconnected(err) => panic!("microphone disconnected: {err}"),
                }
            }
            let stats = capture.stop().unwrap();
            assert!(stats.duration_ms >= 2000);
            assert!(
                !events
                    .try_iter()
                    .any(|e| matches!(e, AudioEvent::Disconnected(_)))
            );
        }
    }

    #[test]
    fn chunking_emits_fixed_chunks_and_remainder_only_on_flush() {
        let (tx, rx) = bounded::<AudioEvent>(8);
        let mut pending = vec![0.0f32; 3500];
        let mut total = 0u64;
        assert!(emit_chunks(&mut pending, 1600, &tx, &mut total, false));
        assert_eq!(pending.len(), 300);
        assert_eq!(total, 3200);
        assert!(emit_chunks(&mut pending, 1600, &tx, &mut total, true));
        assert_eq!(total, 3500);
        assert!(pending.is_empty());
        drop(tx);
        let sizes: Vec<usize> = rx
            .iter()
            .map(|e| match e {
                AudioEvent::Chunk(c) => c.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(sizes, vec![1600, 1600, 300]);
    }

    #[test]
    fn channel_conversion_averages_channels_to_mono() {
        // Two frames of stereo: (1.0, -1.0) and (0.5, 0.5).
        let interleaved = [0.5f32, -0.5, 0.25, 0.25];
        let mono = to_mono(&interleaved, 2);
        assert_eq!(mono.len(), 2);
        assert!(mono[0].abs() < 1e-6);
        assert!((mono[1] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn integer_samples_are_scaled() {
        let samples = [0i16, i16::MAX, i16::MIN];
        let mono = to_mono(&samples, 1);
        assert_eq!(mono[0], 0.0);
        assert!((mono[1] - 1.0).abs() < 1e-4);
        assert!((mono[2] + 1.0).abs() < 1e-4);
    }
}
