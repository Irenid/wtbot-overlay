//! Optional, fully toggleable local sound alerts for server tactical callouts & commander pings.
//!
//! Synthesizes crisp short 16-bit PCM WAV chimes in pure Rust (zero bundled audio assets and
//! zero extra native C audio libraries), playing non-blockingly via `pw-play`/`paplay`/`aplay`
//! on Linux or Win32 `PlaySoundW` (`SND_MEMORY | SND_SYNC` on a worker thread) on Windows.

use std::f32::consts::TAU;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::state::StateStore;
use overlay_net::sse::SseAudioCue;

const SAMPLE_RATE: u32 = 22_050;
const MIN_CUE_COOLDOWN: Duration = Duration::from_millis(2_500);

/// Synthesizes a 16-bit mono PCM WAV buffer for a short sequence of `(freq_hz, duration_ms)` tones.
pub(crate) fn synthesize_chime_wav(tones: &[(f32, u32)], volume: f32) -> Vec<u8> {
    let gain = volume.clamp(0.0, 1.0) * 0.35;
    let total_samples: usize = tones
        .iter()
        .map(|(_, ms)| ((u64::from(*ms) * u64::from(SAMPLE_RATE)) / 1_000) as usize)
        .sum();
    let data_bytes = u32::try_from(total_samples.saturating_mul(2)).unwrap_or(u32::MAX);
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);

    // Standard 44-byte RIFF/WAVE PCM header (16-bit mono, 22,050 Hz).
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&data_bytes.saturating_add(36).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2_u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    for &(freq, ms) in tones {
        let count = ((u64::from(ms) * u64::from(SAMPLE_RATE)) / 1_000) as usize;
        let fade = (count / 8).max(1);
        for i in 0..count {
            let env = if i < fade {
                i as f32 / fade as f32
            } else if i + fade >= count {
                (count - i) as f32 / fade as f32
            } else {
                1.0
            };
            let t = i as f32 / SAMPLE_RATE as f32;
            let sample = (TAU * freq * t).sin() * gain * env;
            let pcm = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            wav.extend_from_slice(&pcm.to_le_bytes());
        }
    }
    wav
}

fn tone_pattern_for(cue: SseAudioCue) -> &'static [(f32, u32)] {
    match cue {
        SseAudioCue::Critical => &[(880.0, 85), (0.0, 35), (1_174.66, 110)],
        SseAudioCue::Action => &[(659.25, 75), (0.0, 25), (880.0, 95)],
        SseAudioCue::CommanderPing => &[(783.99, 70), (0.0, 20), (587.33, 90)],
    }
}

/// Cooldown-guarded, config-aware audio alert dispatcher.
pub(crate) struct AudioAlertPlayer {
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    last_played: Mutex<Option<Instant>>,
}

impl AudioAlertPlayer {
    pub(crate) fn new(config_store: Arc<ConfigStore>, store: Arc<StateStore>) -> Self {
        Self {
            config_store,
            store,
            last_played: Mutex::new(None),
        }
    }

    /// Plays a non-blocking local alert chime if enabled, unmuted, matching severity filter,
    /// and outside the anti-spam cooldown window.
    pub(crate) fn play(&self, cue: SseAudioCue) {
        let snap = self.store.load();
        if snap.audio_muted {
            return;
        }
        let cfg = self.config_store.load();
        if !cfg.audio.enabled || cfg.audio.volume <= 0.001 {
            return;
        }
        let allowed = match cue {
            SseAudioCue::Critical => cfg.audio.alert_critical,
            SseAudioCue::Action => cfg.audio.alert_action,
            SseAudioCue::CommanderPing => cfg.audio.alert_commander_ping,
        };
        if !allowed {
            return;
        }
        {
            let mut guard = self
                .last_played
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_some_and(|t| t.elapsed() < MIN_CUE_COOLDOWN) {
                return;
            }
            *guard = Some(Instant::now());
        }
        let wav = synthesize_chime_wav(tone_pattern_for(cue), cfg.audio.volume);
        spawn_play_wav(wav);
    }
}

#[cfg(target_os = "linux")]
fn spawn_play_wav(wav: Vec<u8>) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    std::thread::spawn(move || {
        // PipeWire `pw-play` accepts stdin via `-`; fall back to `paplay` or `aplay`.
        for (bin, args) in [
            ("pw-play", ["-"].as_slice()),
            ("paplay", &[][..]),
            ("aplay", ["-q", "-"].as_slice()),
        ] {
            if let Ok(mut child) = Command::new(bin)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(&wav);
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return;
                }
            }
        }
    });
}

#[cfg(target_os = "windows")]
fn spawn_play_wav(wav: Vec<u8>) {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    use windows::core::PCWSTR;

    std::thread::spawn(move || {
        // SAFETY: `wav` is owned on this thread's heap and stays alive for the entire
        // synchronous `PlaySoundW(..., SND_MEMORY | SND_SYNC)` call. Win32 reads raw
        // RIFF/WAVE bytes from the pointer regardless of `PCWSTR` typing.
        #[allow(clippy::cast_ptr_alignment)]
        unsafe {
            let _ = PlaySoundW(
                PCWSTR(wav.as_ptr().cast()),
                HMODULE::default(),
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            );
        }
    });
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn spawn_play_wav(_wav: Vec<u8>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_valid_pcm_wav_header_and_respects_zero_volume() {
        let wav = synthesize_chime_wav(&[(880.0, 50)], 0.8);
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert!(wav[44..].iter().any(|&b| b != 0));

        let silent = synthesize_chime_wav(&[(880.0, 50)], 0.0);
        assert!(silent[44..].iter().all(|&b| b == 0));
    }
}
