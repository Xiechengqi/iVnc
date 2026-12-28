//! Audio runtime implementation.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const FRAMES_PER_SECOND: u32 = 50;

/// Audio configuration
#[derive(Debug, Clone)]
pub struct AudioConfig {
    /// Sample rate (Hz)
    pub sample_rate: u32,
    /// Channel count (1 or 2)
    pub channels: u16,
    /// Target bitrate (bps)
    pub bitrate: u32,
}

impl AudioConfig {
    #[allow(dead_code)]
    pub fn with_bitrate(&self, bitrate: u32) -> Self {
        Self {
            sample_rate: self.sample_rate,
            channels: self.channels,
            bitrate,
        }
    }
}

/// Encoded audio packet
#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub data: Vec<u8>,
    /// Estimated time of the first PCM sample, before encoding or queueing.
    pub captured: Instant,
    pub timestamp: u32,
}

impl AudioPacket {
    pub const DURATION: Duration = Duration::from_millis(1000 / FRAMES_PER_SECOND as u64);
    // Capture and both mpsc hops share a single age limit.
    const MAX_AGE: Duration = Duration::from_millis(200);
    pub const QUEUE_CAPACITY: usize =
        (Self::MAX_AGE.as_millis() / Self::DURATION.as_millis()) as usize;

    pub fn is_fresh(&self, now: Instant) -> bool {
        now.duration_since(self.captured) <= Self::MAX_AGE
    }
}

#[cfg(any(feature = "audio", feature = "pulseaudio"))]
#[derive(Default)]
struct AudioClock(u32);

#[cfg(any(feature = "audio", feature = "pulseaudio"))]
impl AudioClock {
    /// The record latency after a full read refers to the end of the frame.
    fn frame(&mut self, read_at: Instant, latency: Option<Duration>) -> Option<(u32, Instant)> {
        // Consume a 48 kHz RTP interval even on stale input, encode failure
        // or a full channel. The PCM rate may differ from the RTP rate.
        let timestamp = self.0;
        self.0 = self.0.wrapping_add(48_000 / FRAMES_PER_SECOND);
        let age = latency?.checked_add(AudioPacket::DURATION)?;
        if age > AudioPacket::MAX_AGE {
            return None;
        }
        Some((timestamp, read_at.checked_sub(age)?))
    }
}

#[cfg(all(not(feature = "audio"), not(feature = "pulseaudio")))]
pub fn run_audio_capture(
    config: AudioConfig,
    _sender: mpsc::Sender<AudioPacket>,
    running: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error>> {
    let _ = (config.sample_rate, config.channels, config.bitrate);
    while running.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(all(feature = "audio", not(feature = "pulseaudio")))]
pub fn run_audio_capture(
    config: AudioConfig,
    sender: mpsc::Sender<AudioPacket>,
    running: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error>> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use opus::{Application, Bitrate, Channels, Encoder};
    use std::collections::VecDeque;

    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or("No default input device")?;
    let supported_config = {
        let mut selected = None;
        if let Ok(configs) = device.supported_input_configs() {
            for cfg in configs {
                if cfg.channels() == config.channels {
                    let min_rate = cfg.min_sample_rate().0;
                    let max_rate = cfg.max_sample_rate().0;
                    if config.sample_rate >= min_rate && config.sample_rate <= max_rate {
                        selected = Some(cfg.with_sample_rate(cpal::SampleRate(config.sample_rate)));
                        break;
                    }
                }
            }
        }
        match selected {
            Some(cfg) => cfg,
            None => device.default_input_config()?,
        }
    };

    let sample_rate = supported_config.sample_rate().0;
    let channel_count = supported_config.channels();
    let channels = match channel_count {
        1 => Channels::Mono,
        2 => Channels::Stereo,
        _ => return Err("Unsupported channel count".into()),
    };

    let mut encoder = Encoder::new(sample_rate, channels, Application::Audio)?;
    encoder.set_bitrate(Bitrate::Bits(config.bitrate as i32))?;
    let encoder = Arc::new(std::sync::Mutex::new(encoder));

    let frame_size = (sample_rate / FRAMES_PER_SECOND) as usize;
    let samples_per_frame = frame_size * channel_count as usize;
    let buffer = Arc::new(std::sync::Mutex::new(VecDeque::<i16>::new()));

    let mut clock = AudioClock::default();
    let stream = match supported_config.sample_format() {
        cpal::SampleFormat::F32 => {
            let buffer_clone = buffer.clone();
            let sender_clone = sender.clone();
            let running_clone = running.clone();
            let encoder_clone = encoder.clone();
            device.build_input_stream(
                &supported_config.config(),
                move |data: &[f32], _| {
                    if !running_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let mut buf = buffer_clone.lock().unwrap();
                    for sample in data {
                        let s = (sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                        buf.push_back(s);
                    }
                    let mut enc = encoder_clone.lock().unwrap();
                    encode_ready_frames(
                        &mut enc,
                        &mut buf,
                        samples_per_frame,
                        &sender_clone,
                        &mut clock,
                    );
                },
                |err| eprintln!("Audio stream error: {:?}", err),
                None,
            )?
        }
        cpal::SampleFormat::I16 => {
            let buffer_clone = buffer.clone();
            let sender_clone = sender.clone();
            let running_clone = running.clone();
            let encoder_clone = encoder.clone();
            device.build_input_stream(
                &supported_config.config(),
                move |data: &[i16], _| {
                    if !running_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let mut buf = buffer_clone.lock().unwrap();
                    for sample in data {
                        buf.push_back(*sample);
                    }
                    let mut enc = encoder_clone.lock().unwrap();
                    encode_ready_frames(
                        &mut enc,
                        &mut buf,
                        samples_per_frame,
                        &sender_clone,
                        &mut clock,
                    );
                },
                |err| eprintln!("Audio stream error: {:?}", err),
                None,
            )?
        }
        cpal::SampleFormat::U16 => {
            let buffer_clone = buffer.clone();
            let sender_clone = sender.clone();
            let running_clone = running.clone();
            let encoder_clone = encoder.clone();
            device.build_input_stream(
                &supported_config.config(),
                move |data: &[u16], _| {
                    if !running_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let mut buf = buffer_clone.lock().unwrap();
                    for sample in data {
                        let s = (*sample as i32 - 32768) as i16;
                        buf.push_back(s);
                    }
                    let mut enc = encoder_clone.lock().unwrap();
                    encode_ready_frames(
                        &mut enc,
                        &mut buf,
                        samples_per_frame,
                        &sender_clone,
                        &mut clock,
                    );
                },
                |err| eprintln!("Audio stream error: {:?}", err),
                None,
            )?
        }
        _ => return Err("Unsupported audio sample format".into()),
    };

    stream.play()?;
    while running.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    drop(stream);

    Ok(())
}

#[cfg(all(feature = "audio", not(feature = "pulseaudio")))]
fn encode_ready_frames(
    encoder: &mut opus::Encoder,
    buffer: &mut std::collections::VecDeque<i16>,
    samples_per_frame: usize,
    sender: &mpsc::Sender<AudioPacket>,
    clock: &mut AudioClock,
) {
    // CPAL can deliver several frames per callback. Estimate their times
    // relative to the end of the batch, without a PulseAudio latency query.
    let read_at = Instant::now();
    while buffer.len() >= samples_per_frame {
        let frame: Vec<i16> = buffer.drain(..samples_per_frame).collect();
        let remaining =
            AudioPacket::DURATION.mul_f64(buffer.len() as f64 / samples_per_frame as f64);
        if let Some((timestamp, captured)) = clock.frame(read_at, Some(remaining)) {
            encode_frame(encoder, &frame, sender, timestamp, captured);
        }
    }
}

/// Auto-detect the monitor source of the default PulseAudio sink.
/// Monitor sources capture application audio output (what you hear),
/// as opposed to microphone input.
#[cfg(feature = "pulseaudio")]
fn detect_pulse_monitor_source() -> Option<String> {
    use std::process::Command;

    // Ask PulseAudio for the default sink name
    let sink_output = Command::new("pactl")
        .args(["get-default-sink"])
        .output()
        .ok()?;

    if sink_output.status.success() {
        let default_sink = String::from_utf8_lossy(&sink_output.stdout)
            .trim()
            .to_string();
        // PipeWire-Pulse may return "@DEFAULT_SINK@" literally — treat as empty
        if !default_sink.is_empty()
            && !default_sink.starts_with('@')
            && default_sink != crate::uplink::devices::MIC_SINK
        {
            let monitor = format!("{}.monitor", default_sink);
            log::info!(
                "Auto-detected audio monitor source: {} (from default sink: {})",
                monitor,
                default_sink
            );
            return Some(monitor);
        }
        log::info!(
            "get-default-sink returned '{}', falling back to source list",
            default_sink
        );
    }

    // Fallback: list sources and pick the first .monitor
    let src_output = Command::new("pactl")
        .args(["list", "sources", "short"])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&src_output.stdout);
    for line in stdout.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() >= 2 && fields[1].ends_with(".monitor") && fields[1] != "ivnc_mic.monitor" {
            log::info!("Auto-detected audio monitor source: {}", fields[1]);
            return Some(fields[1].to_string());
        }
    }
    None
}

#[cfg(feature = "pulseaudio")]
fn capture_attributes(config: &AudioConfig) -> libpulse_binding::def::BufferAttr {
    // S16LE, interleaved. Allow a few missed wakeups without accepting the
    // multi-second default fragment of a null sink's monitor.
    let fragsize = (config.sample_rate / FRAMES_PER_SECOND) * u32::from(config.channels) * 2;
    libpulse_binding::def::BufferAttr {
        fragsize,
        maxlength: 4 * fragsize,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
    }
}

#[cfg(feature = "pulseaudio")]
pub fn run_audio_capture(
    config: AudioConfig,
    sender: mpsc::Sender<AudioPacket>,
    running: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error>> {
    use libpulse_binding::sample::{Format, Spec};
    use libpulse_binding::stream::Direction;
    use libpulse_simple_binding::Simple;
    use opus::{Application, Bitrate, Channels, Encoder};

    let channels = match config.channels {
        1 => Channels::Mono,
        2 => Channels::Stereo,
        _ => return Err("Unsupported channel count".into()),
    };

    let spec = Spec {
        format: Format::S16le,
        rate: config.sample_rate,
        channels: config.channels as u8,
    };

    let mut encoder = Encoder::new(config.sample_rate, channels, Application::Audio)?;
    encoder.set_bitrate(Bitrate::Bits(config.bitrate as i32))?;

    let attr = capture_attributes(&config);
    let mut read_buf = vec![0u8; attr.fragsize as usize];
    let mut frame = vec![0i16; read_buf.len() / 2];
    let mut clock = AudioClock::default();

    // Outer loop: reconnect to PulseAudio on errors (timeout, disconnect, etc.)
    while running.load(std::sync::atomic::Ordering::Relaxed) {
        // Re-detect source each attempt (PulseAudio may start after iVnc)
        let source = std::env::var("PULSE_SOURCE")
            .ok()
            .or_else(|| detect_pulse_monitor_source());
        // An unspecified source follows the default recording device.
        // Never send a physical or injected microphone back as playback.
        let Some(source_ref) = source.as_deref() else {
            std::thread::sleep(std::time::Duration::from_secs(3));
            continue;
        };

        let simple = match Simple::new(
            None,
            "ivnc",
            Direction::Record,
            Some(source_ref),
            "capture",
            &spec,
            None,
            Some(&attr),
        ) {
            Ok(s) => {
                log::info!("PulseAudio capture opened (source: {:?})", source_ref);
                s
            }
            Err(e) => {
                log::warn!("PulseAudio connect failed (retrying in 3s): {}", e);
                std::thread::sleep(std::time::Duration::from_secs(3));
                continue;
            }
        };

        let mut warned_latency = false;
        while running.load(std::sync::atomic::Ordering::Relaxed) {
            if let Err(e) = simple.read(&mut read_buf) {
                log::warn!("PulseAudio read error (reconnecting): {}", e);
                break;
            }
            let read_at = Instant::now();
            let latency = match simple.get_latency() {
                Ok(us) => Some(Duration::from_micros(us.0)),
                Err(e) => {
                    if !warned_latency {
                        log::warn!(
                            "Dropping audio while PulseAudio latency is unavailable: {}",
                            e
                        );
                        warned_latency = true;
                    }
                    None
                }
            };
            let Some((timestamp, captured)) = clock.frame(read_at, latency) else {
                // Drain old or undated PCM without encoding it into a burst.
                continue;
            };
            for (sample, chunk) in frame.iter_mut().zip(read_buf.chunks_exact(2)) {
                *sample = i16::from_le_bytes([chunk[0], chunk[1]]);
            }
            encode_frame(&mut encoder, &frame, &sender, timestamp, captured);
        }
    }

    Ok(())
}

#[cfg(any(feature = "audio", feature = "pulseaudio"))]
fn encode_frame(
    encoder: &mut opus::Encoder,
    frame: &[i16],
    sender: &mpsc::Sender<AudioPacket>,
    timestamp: u32,
    captured: Instant,
) {
    let mut out = vec![0u8; 4000];
    if let Ok(len) = encoder.encode(frame, &mut out) {
        out.truncate(len);
        let _ = sender.try_send(AudioPacket {
            data: out,
            captured,
            timestamp,
        });
    }
}

#[cfg(all(test, any(feature = "audio", feature = "pulseaudio")))]
mod tests {
    use super::*;

    #[cfg(feature = "pulseaudio")]
    #[test]
    fn pulse_requests_one_s16le_frame_and_limits_buffering_to_four() {
        for (sample_rate, channels, bytes) in
            [(48_000, 2, 3840), (48_000, 1, 1920), (16_000, 1, 640)]
        {
            let attr = capture_attributes(&AudioConfig {
                sample_rate,
                channels,
                bitrate: 128_000,
            });
            assert_eq!(attr.fragsize, bytes);
            assert_eq!(attr.maxlength, 4 * bytes);
            assert_eq!([attr.tlength, attr.prebuf, attr.minreq], [u32::MAX; 3]);
        }
    }

    #[test]
    fn stream_latency_and_queue_time_share_the_same_deadline() {
        let mut clock = AudioClock::default();
        let read_at = Instant::now();
        let (timestamp, captured) = clock
            .frame(read_at, Some(Duration::from_millis(60)))
            .unwrap();
        assert_eq!(read_at - captured, Duration::from_millis(80));
        let packet = AudioPacket {
            data: vec![],
            captured,
            timestamp,
        };
        assert!(packet.is_fresh(read_at + Duration::from_millis(120)));
        assert!(!packet.is_fresh(read_at + Duration::from_millis(121)));
    }

    #[test]
    fn stale_or_undated_capture_leaves_a_gap_even_across_rtp_wrap() {
        let mut clock = AudioClock(u32::MAX - 959);
        let now = Instant::now();
        assert_eq!(clock.frame(now, Some(Duration::from_secs(2))), None);
        assert_eq!(clock.frame(now, None), None);
        assert_eq!(clock.frame(now, Some(Duration::from_millis(181))), None);
        assert_eq!(
            clock.frame(now, Some(Duration::from_millis(180))),
            Some((1920, now - Duration::from_millis(200)))
        );
    }

    #[test]
    fn dropped_audio_advances_the_rtp_clock() {
        let mut encoder =
            opus::Encoder::new(16_000, opus::Channels::Mono, opus::Application::Audio).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let mut clock = AudioClock::default();
        let start = Instant::now();
        let mut capture = |ms| {
            let at = start + Duration::from_millis(ms);
            let (ts, captured) = clock.frame(at, Some(Duration::ZERO)).unwrap();
            encode_frame(&mut encoder, &[0; 320], &tx, ts, captured);
        };
        capture(20);
        capture(40); // channel full
        let first = rx.try_recv().unwrap();
        assert_eq!(first.timestamp, 0);
        assert_eq!(first.captured, start);
        capture(60);
        assert_eq!(rx.try_recv().unwrap().timestamp, 1920);
    }
}
