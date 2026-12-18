use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const SAMPLE_RATE: u32 = 16_000;
pub const BLOCKSIZE: usize = 1600; // 100 ms @ 16 kHz
pub const SILENCE_TH: f32 = 0.004;
pub const SPEECH_RMS_TH: f32 = 0.008;
pub const CONFIDENT_SPEECH_RMS_TH: f32 = 0.020;
pub const SILENCE_BLK: usize = 8; // 0.8 s of silence -> flush
pub const MAX_BLOCKS: usize = 150; // 15 s max per utterance
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(2);
const WATCHDOG_BACKOFF_MAX: Duration = Duration::from_secs(10);

pub type FlushCallback = Arc<dyn Fn(u64, Vec<f32>) + Send + Sync>;

pub struct SharedAudioState {
    pub recording: AtomicBool,
    pub cancelled: AtomicBool,
    pub level_bits: AtomicU32, // f32::to_bits
    pub utterance_id: AtomicU64,
    blocks: Mutex<Vec<Vec<f32>>>,
    silence_count: Mutex<usize>,
    stream_alive: AtomicBool,
    flush_cb: FlushCallback,
}

impl SharedAudioState {
    pub fn new(flush_cb: FlushCallback) -> Self {
        Self {
            recording: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            level_bits: AtomicU32::new(0.0f32.to_bits()),
            utterance_id: AtomicU64::new(1),
            blocks: Mutex::new(Vec::new()),
            silence_count: Mutex::new(0),
            stream_alive: AtomicBool::new(false),
            flush_cb,
        }
    }

    pub fn set_level(&self, rms: f32) {
        self.level_bits.store(rms.to_bits(), Ordering::Relaxed);
    }

    pub fn get_level(&self) -> f32 {
        f32::from_bits(self.level_bits.load(Ordering::Relaxed))
    }

    pub fn begin_recording(&self) {
        self.blocks.lock().unwrap().clear();
        *self.silence_count.lock().unwrap() = 0;
        self.utterance_id.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(false, Ordering::SeqCst);
        self.recording.store(true, Ordering::SeqCst);
    }

    pub fn end_recording(&self, cancel: bool) {
        self.cancelled.store(cancel, Ordering::SeqCst);
        self.recording.store(false, Ordering::SeqCst);
        self.set_level(0.0);
    }

    pub fn clear_buffer(&self) {
        self.blocks.lock().unwrap().clear();
        *self.silence_count.lock().unwrap() = 0;
        self.utterance_id.fetch_add(1, Ordering::SeqCst);
    }

    /// Returns a non-destructive copy of the current in-flight utterance audio
    /// for live streaming ASR, along with its `utterance_id`.
    pub fn snapshot_audio(&self) -> Option<(u64, Vec<f32>)> {
        if !self.recording.load(Ordering::Relaxed) {
            return None;
        }
        let blocks = self.blocks.lock().unwrap();
        if blocks.len() < 8 {
            // Need at least ~0.8 s before first partial pass
            return None;
        }
        let utt_id = self.utterance_id.load(Ordering::SeqCst);
        let total: usize = blocks.iter().map(|b| b.len()).sum();
        let mut audio = Vec::with_capacity(total);
        for b in blocks.iter() {
            audio.extend_from_slice(b);
        }
        Some((utt_id, audio))
    }

    pub fn flush(&self) {
        let mut blocks = self.blocks.lock().unwrap();
        if blocks.is_empty() {
            return;
        }
        let utt_id = self.utterance_id.fetch_add(1, Ordering::SeqCst);
        let total: usize = blocks.iter().map(|b| b.len()).sum();
        let mut audio = Vec::with_capacity(total);
        for b in blocks.drain(..) {
            audio.extend_from_slice(&b);
        }
        *self.silence_count.lock().unwrap() = 0;
        drop(blocks);

        let cb = self.flush_cb.clone();
        thread::spawn(move || cb(utt_id, audio));
    }

    fn push_block(&self, blk: Vec<f32>) {
        let rms = compute_rms(&blk);
        let is_rec = self.recording.load(Ordering::Relaxed);
        self.set_level(if is_rec { rms } else { 0.0 });
        if !is_rec {
            return;
        }
        let should_flush = {
            let mut blocks = self.blocks.lock().unwrap();
            let mut sil = self.silence_count.lock().unwrap();
            blocks.push(blk);
            if rms < SILENCE_TH {
                *sil += 1;
            } else {
                *sil = 0;
            }
            if *sil >= SILENCE_BLK && blocks.len() <= *sil {
                blocks.clear();
                *sil = 0;
                None
            } else {
                Some(*sil >= SILENCE_BLK || blocks.len() >= MAX_BLOCKS)
            }
        };
        if should_flush == Some(true) {
            self.flush();
        }
    }
}

pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

pub fn max_block_rms(audio: &[f32]) -> f32 {
    if audio.is_empty() {
        return 0.0;
    }
    audio
        .chunks(BLOCKSIZE)
        .map(compute_rms)
        .fold(0.0f32, f32::max)
}

pub fn has_speech_energy(audio: &[f32]) -> bool {
    let voiced = audio
        .chunks(BLOCKSIZE)
        .filter(|c| compute_rms(c) >= SILENCE_TH)
        .count();
    voiced >= 3 && max_block_rms(audio) >= SPEECH_RMS_TH
}

pub fn trim_trailing_silence(audio: &[f32]) -> Vec<f32> {
    if audio.is_empty() {
        return Vec::new();
    }
    let threshold = SILENCE_TH * 0.4;
    let chunks: Vec<&[f32]> = audio.chunks(BLOCKSIZE).collect();
    let last_non_silent = chunks.iter().rposition(|c| compute_rms(c) >= threshold);
    match last_non_silent {
        Some(idx) => {
            let end = ((idx + 1) * BLOCKSIZE).min(audio.len());
            audio[..end].to_vec()
        }
        None => Vec::new(),
    }
}

pub fn normalize(mut audio: Vec<f32>) -> Vec<f32> {
    let peak = audio.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
    if peak > 0.01 {
        let scale = (0.95 / peak).min(12.0);
        for s in &mut audio {
            *s *= scale;
        }
    }
    audio
}

/// Starts the mic capture thread + watchdog that auto-reopens the stream on errors.
pub fn spawn_mic_watchdog(state: Arc<SharedAudioState>) {
    thread::Builder::new()
        .name("mic-watchdog".into())
        .spawn(move || {
            let mut active_stream: Option<Stream> = open_stream(state.clone());
            let mut backoff = WATCHDOG_INTERVAL;

            loop {
                thread::sleep(backoff);
                if active_stream.is_some() && state.stream_alive.load(Ordering::Relaxed) {
                    backoff = WATCHDOG_INTERVAL;
                    continue;
                }
                if state.recording.load(Ordering::Relaxed) {
                    // Do not disturb an in-flight utterance
                    continue;
                }
                drop(active_stream.take());
                active_stream = open_stream(state.clone());
                if active_stream.is_some() {
                    backoff = WATCHDOG_INTERVAL;
                } else {
                    backoff = (backoff * 2).min(WATCHDOG_BACKOFF_MAX);
                }
            }
        })
        .expect("Failed to spawn mic-watchdog");
}

fn open_stream(state: Arc<SharedAudioState>) -> Option<Stream> {
    let host = cpal::default_host();
    let device = match host.default_input_device() {
        Some(d) => d,
        None => {
            log::warn!("No default input audio device found");
            return None;
        }
    };
    let default_cfg = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Failed to get default input config: {e}");
            return None;
        }
    };

    let channels = default_cfg.channels() as usize;
    let src_rate = default_cfg.sample_rate().0;
    let sample_format = default_cfg.sample_format();
    let config: cpal::StreamConfig = default_cfg.into();

    let state_err = state.clone();
    let err_fn = move |err| {
        log::warn!("Audio input stream error: {err}");
        state_err.stream_alive.store(false, Ordering::Relaxed);
    };

    // Accumulator for 16 kHz mono blocks
    let mut accum: Vec<f32> = Vec::with_capacity(BLOCKSIZE * 2);
    let mut phase: f64 = 0.0;
    let step: f64 = src_rate as f64 / SAMPLE_RATE as f64;
    let state_cb = state.clone();

    let mut process_mono = move |mono: &[f32]| {
        if src_rate == SAMPLE_RATE {
            accum.extend_from_slice(mono);
        } else {
            // Simple linear resampling to 16 kHz
            while (phase as usize) < mono.len() {
                let idx = phase as usize;
                let frac = (phase - idx as f64) as f32;
                let s0 = mono[idx];
                let s1 = mono.get(idx + 1).copied().unwrap_or(s0);
                accum.push(s0 + (s1 - s0) * frac);
                phase += step;
            }
            phase -= mono.len() as f64;
            if phase < 0.0 {
                phase = 0.0;
            }
        }
        while accum.len() >= BLOCKSIZE {
            let blk: Vec<f32> = accum.drain(..BLOCKSIZE).collect();
            state_cb.push_block(blk);
        }
    };

    let stream_res = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                let mono: Vec<f32> = if channels == 1 {
                    data.to_vec()
                } else {
                    data.chunks(channels)
                        .map(|f| f.iter().sum::<f32>() / channels as f32)
                        .collect()
                };
                process_mono(&mono);
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &config,
            move |data: &[i16], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| {
                        let sum: f32 = f.iter().map(|&s| s as f32 / 32768.0).sum();
                        sum / channels as f32
                    })
                    .collect();
                process_mono(&mono);
            },
            err_fn,
            None,
        ),
        other => {
            log::warn!("Unsupported sample format: {other:?}");
            return None;
        }
    };

    match stream_res {
        Ok(stream) => {
            if let Err(e) = stream.play() {
                log::warn!("Failed to start mic stream: {e}");
                return None;
            }
            state.stream_alive.store(true, Ordering::Relaxed);
            log::info!(
                "Mic stream opened ({} Hz, {} ch, {:?})",
                src_rate,
                channels,
                sample_format
            );
            Some(stream)
        }
        Err(e) => {
            log::warn!("Failed to build mic stream: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_block_rms_empty_and_constant() {
        assert_eq!(max_block_rms(&[]), 0.0);
        let audio = vec![0.05f32; BLOCKSIZE * 2];
        assert!((max_block_rms(&audio) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn has_speech_energy_requires_two_voiced_blocks_and_peak() {
        // Two voiced blocks -> not enough activity
        assert!(!has_speech_energy(&vec![0.02f32; BLOCKSIZE * 2]));
        // Three voiced blocks with sufficient peak energy -> speech
        assert!(has_speech_energy(&vec![0.02f32; BLOCKSIZE * 3]));
        // Only one block -> not enough activity
        assert!(!has_speech_energy(&vec![0.05f32; BLOCKSIZE]));
        // Blocks above SILENCE_TH but overall too quiet
        assert!(!has_speech_energy(&vec![0.005f32; BLOCKSIZE * 3]));
        // Empty
        assert!(!has_speech_energy(&[]));
    }

    #[test]
    fn normalize_caps_gain_at_12x() {
        let quiet = normalize(vec![0.02f32; BLOCKSIZE]);
        let peak = quiet.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!((peak - 0.24).abs() < 1e-5); // 0.02 * 12, not 0.95
        let loud = normalize(vec![0.1f32; BLOCKSIZE]);
        let peak = loud.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
        assert!((peak - 0.95).abs() < 1e-5);
    }
}
