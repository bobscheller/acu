//! Cross-platform async audio I/O for Gemini Live voice streaming (PipeWire / PulseAudio).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acu_proto::AudioBackend;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use once_cell::sync::OnceCell;
#[cfg(target_os = "linux")]
use serde_json::{json, Value};
#[cfg(not(target_os = "linux"))]
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;

pub const MIC_SAMPLE_RATE: u32 = 16_000;
pub const MIC_CHUNK_MS: u32 = 100;
/// 16-bit mono PCM @ 16 kHz -> 3200 bytes per 100 ms chunk.
pub const MIC_CHUNK_BYTES: usize = (MIC_SAMPLE_RATE as usize * 2 * MIC_CHUNK_MS as usize) / 1000;
pub const SPEAKER_SAMPLE_RATE: u32 = 24_000;
/// 24 kHz * 2 bytes/sample = 48000 bytes/s.
const SPEAKER_BYTES_PER_SEC: f64 = (SPEAKER_SAMPLE_RATE * 2) as f64;
pub const ECHO_TAIL_S: f64 = 0.45;

static AUDIO_EPOCH: OnceCell<Instant> = OnceCell::new();

fn monotonic_now() -> f64 {
    AUDIO_EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Compute normalized RMS amplitude (`0.0..=1.0`) for 16-bit little-endian mono PCM.
pub fn pcm16_rms(pcm: &[u8]) -> f64 {
    let usable_len = pcm.len() - (pcm.len() % 2);
    if usable_len == 0 {
        return 0.0;
    }
    let sample_count = usable_len / 2;
    let mut energy = 0.0f64;
    for chunk in pcm[..usable_len].chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f64;
        energy += s * s;
    }
    let rms = (energy / sample_count as f64).sqrt();
    (rms / 8000.0).min(1.0)
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = candidate.metadata() {
                    if (meta.permissions().mode() & 0o111) != 0 {
                        return Some(candidate);
                    }
                }
            }
            #[cfg(not(unix))]
            {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
/// Detect native PipeWire / PulseAudio CLI tools on Linux.
pub fn detect_audio_tools() -> Value {
    let pw_record = find_in_path("pw-record").map(|p| p.to_string_lossy().into_owned());
    let pw_play = find_in_path("pw-play").map(|p| p.to_string_lossy().into_owned());
    if pw_record.is_some() && pw_play.is_some() {
        return json!({
            "ok": true,
            "driver": "pipewire",
            "record_bin": pw_record,
            "play_bin": pw_play,
        });
    }

    let parec = find_in_path("parec").map(|p| p.to_string_lossy().into_owned());
    let pacat = find_in_path("pacat").map(|p| p.to_string_lossy().into_owned());
    if parec.is_some() && pacat.is_some() {
        return json!({
            "ok": true,
            "driver": "pulseaudio",
            "record_bin": parec,
            "play_bin": pacat,
        });
    }

    json!({
        "ok": false,
        "driver": "unavailable",
        "record_bin": pw_record.or(parec),
        "play_bin": pw_play.or(pacat),
    })
}

struct RecordProc {
    child: Child,
    stdout: ChildStdout,
}

struct PlayProc {
    child: Child,
    stdin: ChildStdin,
}

async fn kill_child(mut child: Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
}

/// Low-latency PipeWire/PulseAudio subprocess PCM stream driver for Linux.
pub struct PipeWireAudioBackend {
    driver: &'static str,
    record_bin: String,
    play_bin: String,
    started: AtomicBool,
    muted: AtomicBool,
    wake: Arc<Notify>,
    playback_end_s: Mutex<f64>,
    record_proc: tokio::sync::Mutex<Option<RecordProc>>,
    play_proc: tokio::sync::Mutex<Option<PlayProc>>,
}

impl PipeWireAudioBackend {
    pub fn new() -> Result<Self> {
        let info = detect_audio_tools();
        if !info.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            bail!(
                "No supported Linux audio streaming tools found (need pw-record/pw-play or parec/pacat)."
            );
        }
        let driver = match info.get("driver").and_then(Value::as_str).unwrap_or("") {
            "pipewire" => "pipewire",
            "pulseaudio" => "pulseaudio",
            _ => "unavailable",
        };
        let record_bin = info
            .get("record_bin")
            .and_then(Value::as_str)
            .context("Missing record_bin")?
            .to_string();
        let play_bin = info
            .get("play_bin")
            .and_then(Value::as_str)
            .context("Missing play_bin")?
            .to_string();

        Ok(Self {
            driver,
            record_bin,
            play_bin,
            started: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            wake: Arc::new(Notify::new()),
            playback_end_s: Mutex::new(0.0),
            record_proc: tokio::sync::Mutex::new(None),
            play_proc: tokio::sync::Mutex::new(None),
        })
    }

    /// Create a lazy fallback instance when probing audio tools fails at startup.
    pub fn new_unavailable() -> Self {
        Self {
            driver: "unavailable",
            record_bin: "pw-record".to_string(),
            play_bin: "pw-play".to_string(),
            started: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            wake: Arc::new(Notify::new()),
            playback_end_s: Mutex::new(0.0),
            record_proc: tokio::sync::Mutex::new(None),
            play_proc: tokio::sync::Mutex::new(None),
        }
    }

    fn spawn_record_proc(&self) -> Result<RecordProc> {
        let mut cmd = Command::new(&self.record_bin);
        if self.driver == "pipewire" {
            cmd.args([
                "--format",
                "s16",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--raw",
                "-",
            ]);
        } else {
            cmd.args([
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--latency-msec=50",
            ]);
        }
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", self.record_bin))?;
        let stdout = child
            .stdout
            .take()
            .context("Failed to capture stdout from audio recorder")?;
        Ok(RecordProc { child, stdout })
    }

    fn spawn_play_proc(&self) -> Result<PlayProc> {
        let mut cmd = Command::new(&self.play_bin);
        if self.driver == "pipewire" {
            cmd.args([
                "--format",
                "s16",
                "--rate",
                "24000",
                "--channels",
                "1",
                "--raw",
                "-",
            ]);
        } else {
            cmd.args([
                "--format=s16le",
                "--rate=24000",
                "--channels=1",
                "--latency-msec=40",
            ]);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", self.play_bin))?;
        let stdin = child
            .stdin
            .take()
            .context("Failed to capture stdin from audio player")?;
        Ok(PlayProc { child, stdin })
    }

    async fn stop_record_proc(&self) {
        let old = self.record_proc.lock().await.take();
        if let Some(rec) = old {
            kill_child(rec.child).await;
        }
    }

    async fn stop_play_proc(&self) {
        let old = self.play_proc.lock().await.take();
        if let Some(play) = old {
            drop(play.stdin);
            kill_child(play.child).await;
        }
    }

    fn note_playback_bytes(&self, pcm24k: &[u8]) {
        let dur_s = pcm24k.len() as f64 / SPEAKER_BYTES_PER_SEC;
        let now = monotonic_now();
        let mut end = self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner());
        *end = end.max(now) + dur_s;
    }

    fn reset_playback_clock(&self) {
        let mut end = self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner());
        *end = 0.0;
    }
}

#[async_trait]
impl AudioBackend for PipeWireAudioBackend {
    fn driver_name(&self) -> &'static str {
        self.driver
    }

    fn muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }

    fn is_playing_output(&self) -> bool {
        if !self.started.load(Ordering::SeqCst) {
            return false;
        }
        let end = *self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner());
        monotonic_now() < (end + ECHO_TAIL_S)
    }

    async fn start(&self) -> Result<()> {
        if self.started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if self.driver == "unavailable" {
            self.started.store(false, Ordering::SeqCst);
            bail!(
                "No supported Linux audio streaming tools found (need pw-record/pw-play or parec/pacat)."
            );
        }
        self.wake.notify_waiters();
        if !self.muted() {
            let mut guard = self.record_proc.lock().await;
            if guard.is_none() {
                *guard = Some(self.spawn_record_proc()?);
            }
        }
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        if !self.started.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        self.wake.notify_waiters();
        self.stop_record_proc().await;
        self.reset_playback_clock();
        self.stop_play_proc().await;
        Ok(())
    }

    async fn set_muted(&self, muted: bool) -> Result<()> {
        self.muted.store(muted, Ordering::SeqCst);
        if muted {
            // Kill pw-record immediately so PipeWire's OS mic-in-use indicator turns off.
            self.stop_record_proc().await;
        } else if self.started.load(Ordering::SeqCst) && self.driver != "unavailable" {
            let mut guard = self.record_proc.lock().await;
            if guard.is_none() {
                *guard = Some(self.spawn_record_proc()?);
            }
        }
        self.wake.notify_waiters();
        Ok(())
    }

    async fn read_mic_chunk(&self) -> Result<Option<Vec<u8>>> {
        while self.started.load(Ordering::SeqCst) {
            if self.muted() {
                let notified = self.wake.notified();
                if !self.started.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                if self.muted() {
                    notified.await;
                }
                continue;
            }

            let mut guard = self.record_proc.lock().await;
            if guard.is_none() {
                match self.spawn_record_proc() {
                    Ok(proc) => *guard = Some(proc),
                    Err(_) => {
                        drop(guard);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                }
            }

            let mut buf = vec![0u8; MIC_CHUNK_BYTES];
            let read_res = match guard.as_mut() {
                Some(rec) => rec.stdout.read_exact(&mut buf).await,
                None => continue,
            };

            match read_res {
                Ok(_) => {
                    drop(guard);
                    if !self.started.load(Ordering::SeqCst) || self.muted() {
                        continue;
                    }
                    return Ok(Some(buf));
                }
                Err(_) => {
                    if let Some(rec) = guard.take() {
                        drop(guard);
                        kill_child(rec.child).await;
                    } else {
                        drop(guard);
                    }
                    if !self.started.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                    if !self.muted() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        }
        Ok(None)
    }

    async fn write_speaker_pcm(&self, pcm24k: &[u8]) -> Result<()> {
        if !self.started.load(Ordering::SeqCst) || pcm24k.is_empty() {
            return Ok(());
        }
        self.note_playback_bytes(pcm24k);

        let mut guard = self.play_proc.lock().await;
        if guard.is_none() {
            *guard = Some(self.spawn_play_proc()?);
        }

        let write_res = match guard.as_mut() {
            Some(play) => match play.stdin.write_all(pcm24k).await {
                Ok(()) => play.stdin.flush().await,
                Err(e) => Err(e),
            },
            None => return Ok(()),
        };

        if let Err(err) = write_res {
            if let Some(play) = guard.take() {
                drop(guard);
                drop(play.stdin);
                kill_child(play.child).await;
            }
            return Err(err).context("Failed to write PCM audio to speaker subprocess");
        }
        Ok(())
    }

    async fn flush_output(&self) -> Result<()> {
        self.reset_playback_clock();
        self.stop_play_proc().await;
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod cpal_backend {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc as std_mpsc, Arc, Mutex};
    use std::time::Duration;

    use acu_proto::AudioBackend;
    use anyhow::{bail, Result};
    use async_trait::async_trait;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, Stream, StreamConfig};
    use serde_json::{json, Value};
    use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};

    use super::{monotonic_now, ECHO_TAIL_S, MIC_CHUNK_BYTES, MIC_SAMPLE_RATE, SPEAKER_BYTES_PER_SEC, SPEAKER_SAMPLE_RATE};

    pub fn detect_audio_tools() -> Value {
        let host = cpal::default_host();
        let in_dev = host.default_input_device().and_then(|d| d.name().ok());
        let out_dev = host.default_output_device().and_then(|d| d.name().ok());
        let ok = in_dev.is_some() && out_dev.is_some();
        json!({
            "ok": ok,
            "driver": if cfg!(windows) { "wasapi" } else { "coreaudio" },
            "input_device": in_dev,
            "output_device": out_dev,
        })
    }

    enum AudioCmd {
        StartMic,
        StopMic,
        EnsureSpeaker,
        StopAll,
    }

    struct Resampler {
        ratio: f64,
        pos: f64,
        prev: f32,
        has_prev: bool,
    }

    impl Resampler {
        fn new(in_rate: u32, out_rate: u32) -> Self {
            Self {
                ratio: in_rate as f64 / out_rate.max(1) as f64,
                pos: 0.0,
                prev: 0.0,
                has_prev: false,
            }
        }

        fn push_sample(&mut self, s: f32, out: &mut Vec<i16>) {
            if !self.has_prev {
                self.prev = s;
                self.has_prev = true;
            }
            while self.pos <= 1.0 {
                let interp = self.prev + (s - self.prev) * self.pos as f32;
                let clamped = (interp * 32767.0).clamp(-32768.0, 32767.0) as i16;
                out.push(clamped);
                self.pos += self.ratio;
            }
            self.pos -= 1.0;
            self.prev = s;
        }
    }

    fn resample_i16(samples: &[i16], in_rate: u32, out_rate: u32) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }
        if in_rate == out_rate {
            return samples.to_vec();
        }
        let ratio = in_rate as f64 / out_rate.max(1) as f64;
        let out_len = ((samples.len() as f64 / ratio).ceil() as usize).max(1);
        let mut out = Vec::with_capacity(out_len);
        let mut pos = 0.0f64;
        while (pos as usize) < samples.len() {
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = samples[idx] as f32;
            let b = samples[(idx + 1).min(samples.len() - 1)] as f32;
            let v = a + (b - a) * frac;
            out.push(v.clamp(-32768.0, 32767.0) as i16);
            pos += ratio;
        }
        out
    }

    fn build_input_stream(tx: mpsc::UnboundedSender<Vec<u8>>) -> Option<Stream> {
        let host = cpal::default_host();
        let device = host.default_input_device()?;
        let supported = device.default_input_config().ok()?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        let in_rate = config.sample_rate.0;

        let rs = Arc::new(Mutex::new(Resampler::new(in_rate, MIC_SAMPLE_RATE)));
        let pcm_buf = Arc::new(Mutex::new(Vec::<u8>::with_capacity(MIC_CHUNK_BYTES * 2)));

        let push_mono = |mono: &[f32], rs: &Arc<Mutex<Resampler>>, pcm_buf: &Arc<Mutex<Vec<u8>>>, tx: &mpsc::UnboundedSender<Vec<u8>>| {
            let mut out_samples = Vec::with_capacity(mono.len());
            {
                let mut r = rs.lock().unwrap_or_else(|e| e.into_inner());
                for &s in mono {
                    r.push_sample(s, &mut out_samples);
                }
            }
            if out_samples.is_empty() {
                return;
            }
            let mut buf = pcm_buf.lock().unwrap_or_else(|e| e.into_inner());
            for s in out_samples {
                buf.extend_from_slice(&s.to_le_bytes());
            }
            while buf.len() >= MIC_CHUNK_BYTES {
                let chunk: Vec<u8> = buf.drain(..MIC_CHUNK_BYTES).collect();
                let _ = tx.send(chunk);
            }
        };

        let err_fn = |_err| {};
        let stream = match sample_format {
            SampleFormat::F32 => {
                let rs_c = rs.clone();
                let buf_c = pcm_buf.clone();
                let tx_c = tx.clone();
                device.build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        let mut mono = Vec::with_capacity(data.len() / channels);
                        for frame in data.chunks(channels) {
                            let sum: f32 = frame.iter().copied().sum();
                            mono.push(sum / frame.len().max(1) as f32);
                        }
                        push_mono(&mono, &rs_c, &buf_c, &tx_c);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let rs_c = rs.clone();
                let buf_c = pcm_buf.clone();
                let tx_c = tx.clone();
                device.build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let mut mono = Vec::with_capacity(data.len() / channels);
                        for frame in data.chunks(channels) {
                            let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                            mono.push(sum / frame.len().max(1) as f32);
                        }
                        push_mono(&mono, &rs_c, &buf_c, &tx_c);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let rs_c = rs.clone();
                let buf_c = pcm_buf.clone();
                let tx_c = tx.clone();
                device.build_input_stream(
                    &config,
                    move |data: &[u16], _| {
                        let mut mono = Vec::with_capacity(data.len() / channels);
                        for frame in data.chunks(channels) {
                            let sum: f32 = frame
                                .iter()
                                .map(|&s| (s as f32 - 32768.0) / 32768.0)
                                .sum();
                            mono.push(sum / frame.len().max(1) as f32);
                        }
                        push_mono(&mono, &rs_c, &buf_c, &tx_c);
                    },
                    err_fn,
                    None,
                )
            }
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some(stream)
    }

    fn build_output_stream(
        queue: Arc<Mutex<VecDeque<i16>>>,
        out_rate_slot: Arc<Mutex<u32>>,
    ) -> Option<Stream> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels.max(1) as usize;
        *out_rate_slot.lock().unwrap_or_else(|e| e.into_inner()) = config.sample_rate.0;

        let err_fn = |_err| {};
        let stream = match sample_format {
            SampleFormat::F32 => {
                let q = queue.clone();
                device.build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        let mut guard = q.lock().unwrap_or_else(|e| e.into_inner());
                        for frame in data.chunks_mut(channels) {
                            let s = guard.pop_front().unwrap_or(0) as f32 / 32768.0;
                            for ch in frame.iter_mut() {
                                *ch = s;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let q = queue.clone();
                device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let mut guard = q.lock().unwrap_or_else(|e| e.into_inner());
                        for frame in data.chunks_mut(channels) {
                            let s = guard.pop_front().unwrap_or(0);
                            for ch in frame.iter_mut() {
                                *ch = s;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let q = queue.clone();
                device.build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        let mut guard = q.lock().unwrap_or_else(|e| e.into_inner());
                        for frame in data.chunks_mut(channels) {
                            let s = (guard.pop_front().unwrap_or(0) as i32 + 32768) as u16;
                            for ch in frame.iter_mut() {
                                *ch = s;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
            }
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some(stream)
    }

    /// Native cross-platform WASAPI (Windows) / CoreAudio (macOS) PCM driver via `cpal`.
    /// Owns `cpal::Stream` instances on a dedicated worker thread so this struct is `Send + Sync`.
    pub struct CpalAudioBackend {
        driver: &'static str,
        started: AtomicBool,
        muted: AtomicBool,
        wake: Arc<Notify>,
        playback_end_s: Mutex<f64>,
        cmd_tx: std_mpsc::Sender<AudioCmd>,
        mic_rx: AsyncMutex<mpsc::UnboundedReceiver<Vec<u8>>>,
        speaker_queue: Arc<Mutex<VecDeque<i16>>>,
        speaker_rate: Arc<Mutex<u32>>,
    }

    impl CpalAudioBackend {
        pub fn new() -> Self {
            let (cmd_tx, cmd_rx) = std_mpsc::channel::<AudioCmd>();
            let (mic_tx, mic_rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let speaker_queue = Arc::new(Mutex::new(VecDeque::<i16>::new()));
            let speaker_rate = Arc::new(Mutex::new(SPEAKER_SAMPLE_RATE));

            let spk_q = speaker_queue.clone();
            let spk_r = speaker_rate.clone();
            let _ = std::thread::Builder::new()
                .name("acu-cpal-audio".to_string())
                .spawn(move || {
                    let mut mic_stream: Option<Stream> = None;
                    let mut spk_stream: Option<Stream> = None;
                    while let Ok(cmd) = cmd_rx.recv() {
                        match cmd {
                            AudioCmd::StartMic => {
                                if mic_stream.is_none() {
                                    mic_stream = build_input_stream(mic_tx.clone());
                                }
                            }
                            AudioCmd::StopMic => {
                                // Dropping stream turns off the OS mic-active indicator immediately.
                                mic_stream = None;
                            }
                            AudioCmd::EnsureSpeaker => {
                                if spk_stream.is_none() {
                                    spk_stream = build_output_stream(spk_q.clone(), spk_r.clone());
                                }
                            }
                            AudioCmd::StopAll => {
                                mic_stream = None;
                                spk_stream = None;
                            }
                        }
                    }
                });

            Self {
                driver: if cfg!(windows) { "wasapi" } else { "coreaudio" },
                started: AtomicBool::new(false),
                muted: AtomicBool::new(false),
                wake: Arc::new(Notify::new()),
                playback_end_s: Mutex::new(0.0),
                cmd_tx,
                mic_rx: AsyncMutex::new(mic_rx),
                speaker_queue,
                speaker_rate,
            }
        }

        fn note_playback_bytes(&self, pcm24k: &[u8]) {
            let dur_s = pcm24k.len() as f64 / SPEAKER_BYTES_PER_SEC;
            let now = monotonic_now();
            let mut end = self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner());
            *end = end.max(now) + dur_s;
        }

        fn reset_playback_clock(&self) {
            *self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        }
    }

    impl Default for CpalAudioBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl AudioBackend for CpalAudioBackend {
        fn driver_name(&self) -> &'static str {
            self.driver
        }

        fn muted(&self) -> bool {
            self.muted.load(Ordering::SeqCst)
        }

        fn is_playing_output(&self) -> bool {
            if !self.started.load(Ordering::SeqCst) {
                return false;
            }
            let end = *self.playback_end_s.lock().unwrap_or_else(|e| e.into_inner());
            monotonic_now() < (end + ECHO_TAIL_S)
        }

        async fn start(&self) -> Result<()> {
            if self.started.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            let info = detect_audio_tools();
            if !info.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                self.started.store(false, Ordering::SeqCst);
                bail!(
                    "No default audio input/output devices found for {} backend.",
                    self.driver
                );
            }
            let _ = self.cmd_tx.send(AudioCmd::EnsureSpeaker);
            if !self.muted() {
                let _ = self.cmd_tx.send(AudioCmd::StartMic);
            }
            self.wake.notify_waiters();
            Ok(())
        }

        async fn stop(&self) -> Result<()> {
            if !self.started.swap(false, Ordering::SeqCst) {
                return Ok(());
            }
            self.reset_playback_clock();
            self.speaker_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            let _ = self.cmd_tx.send(AudioCmd::StopAll);
            self.wake.notify_waiters();
            Ok(())
        }

        async fn set_muted(&self, muted: bool) -> Result<()> {
            self.muted.store(muted, Ordering::SeqCst);
            if muted {
                let _ = self.cmd_tx.send(AudioCmd::StopMic);
            } else if self.started.load(Ordering::SeqCst) {
                let _ = self.cmd_tx.send(AudioCmd::StartMic);
            }
            self.wake.notify_waiters();
            Ok(())
        }

        async fn read_mic_chunk(&self) -> Result<Option<Vec<u8>>> {
            while self.started.load(Ordering::SeqCst) {
                if self.muted() {
                    let notified = self.wake.notified();
                    if !self.started.load(Ordering::SeqCst) {
                        return Ok(None);
                    }
                    if self.muted() {
                        notified.await;
                    }
                    continue;
                }
                let mut rx = self.mic_rx.lock().await;
                tokio::select! {
                    chunk = rx.recv() => {
                        match chunk {
                            Some(data) => {
                                if !self.started.load(Ordering::SeqCst) || self.muted() {
                                    continue;
                                }
                                return Ok(Some(data));
                            }
                            None => return Ok(None),
                        }
                    }
                    _ = self.wake.notified() => continue,
                    _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
                }
            }
            Ok(None)
        }

        async fn write_speaker_pcm(&self, pcm24k: &[u8]) -> Result<()> {
            if !self.started.load(Ordering::SeqCst) || pcm24k.is_empty() {
                return Ok(());
            }
            let _ = self.cmd_tx.send(AudioCmd::EnsureSpeaker);
            self.note_playback_bytes(pcm24k);

            let samples: Vec<i16> = pcm24k
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            let out_rate = *self.speaker_rate.lock().unwrap_or_else(|e| e.into_inner());
            let resampled = resample_i16(&samples, SPEAKER_SAMPLE_RATE, out_rate);
            let mut q = self.speaker_queue.lock().unwrap_or_else(|e| e.into_inner());
            q.extend(resampled);
            Ok(())
        }

        async fn flush_output(&self) -> Result<()> {
            self.reset_playback_clock();
            self.speaker_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            Ok(())
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub use cpal_backend::{detect_audio_tools, CpalAudioBackend};
