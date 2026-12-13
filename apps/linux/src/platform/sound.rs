//! Linux notification and clipboard-monitoring sound effects.
//!
//! Mirrors Kotlin `DesktopSoundService.kt` (`errorSound`, `successSound`,
//! `enablePasteboardListening`, `disablePasteboardListening`):
//! - Honors `SettingsSnapshot::enable_sound_effect`.
//! - Synthesizes clean, soft 16-bit PCM WAV cues in pure Rust (zero licensing risk, zero extra
//!   native audio library build dependencies) and caches them under `$XDG_RUNTIME_DIR` (or temp).
//! - Plays asynchronously via the first available Linux audio CLI (`pw-play`, `paplay`, `aplay`,
//!   or `canberra-gtk-play`), degrading silently when running headless or without audio output.

use std::f32::consts::PI;
use std::ffi::CString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crosspaste_ui_core::NotificationMessageType;

const SAMPLE_RATE: u32 = 22_050;
const SOUND_THROTTLE: Duration = Duration::from_millis(150);

/// Four semantic sound cues matching Kotlin `DesktopSoundService.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundEffect {
    Error,
    Success,
    EnablePasteboardListening,
    DisablePasteboardListening,
}

impl SoundEffect {
    pub fn from_notification(kind: NotificationMessageType) -> Option<Self> {
        match kind {
            NotificationMessageType::Error => Some(Self::Error),
            NotificationMessageType::Success => Some(Self::Success),
            NotificationMessageType::Info | NotificationMessageType::Warning => None,
        }
    }

    fn cache_file_name(self) -> &'static str {
        match self {
            Self::Error => "cp-error-v1.wav",
            Self::Success => "cp-success-v1.wav",
            Self::EnablePasteboardListening => "cp-listen-on-v1.wav",
            Self::DisablePasteboardListening => "cp-listen-off-v1.wav",
        }
    }

    fn freedesktop_event_id(self) -> &'static str {
        match self {
            Self::Error => "dialog-error",
            Self::Success => "complete",
            Self::EnablePasteboardListening => "bell",
            Self::DisablePasteboardListening => "message",
        }
    }
}

static LAST_PLAYED: Mutex<Option<(SoundEffect, Instant)>> = Mutex::new(None);

/// Plays `effect` asynchronously off the UI thread when `enabled` is `true`.
pub fn play_sound_if_enabled(enabled: bool, effect: SoundEffect) {
    if !enabled {
        return;
    }
    let now = Instant::now();
    {
        let mut guard = LAST_PLAYED.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((prev_effect, prev_at)) = *guard
            && prev_effect == effect
            && now.saturating_duration_since(prev_at) < SOUND_THROTTLE
        {
            return;
        }
        *guard = Some((effect, now));
    }

    std::thread::Builder::new()
        .name("crosspaste-sound".into())
        .spawn(move || {
            play_sound_blocking(effect);
        })
        .ok();
}

fn play_sound_blocking(effect: SoundEffect) {
    if let Some(wav_path) = ensure_cached_wav(effect) {
        for (cmd, args) in [
            ("pw-play", vec![wav_path.to_string_lossy().into_owned()]),
            ("paplay", vec![wav_path.to_string_lossy().into_owned()]),
            (
                "aplay",
                vec!["-q".to_owned(), wav_path.to_string_lossy().into_owned()],
            ),
        ] {
            if run_audio_cli(cmd, &args) {
                return;
            }
        }
    }

    // Fallback to freedesktop sound theme if no PCM player is available.
    let _ = run_audio_cli(
        "canberra-gtk-play",
        &["-i".to_owned(), effect.freedesktop_event_id().to_owned()],
    );
}

fn run_audio_cli(binary: &str, args: &[String]) -> bool {
    Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

static PRIVATE_CACHE_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

fn current_euid() -> u32 {
    // SAFETY: `geteuid()` is always safe to call on Unix.
    unsafe { libc::geteuid() }
}

/// Validates that `dir` exists as a real directory (not a symlink), is owned by `expected_uid`,
/// and is not writable by group or others (`mode & 0o022 == 0`).
fn is_trusted_private_dir(dir: &Path, expected_uid: u32) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    meta.file_type().is_dir() && meta.uid() == expected_uid && (meta.mode() & 0o022) == 0
}

fn ensure_private_subdir(parent: &Path, name: &str, expected_uid: u32) -> Option<PathBuf> {
    if !is_trusted_private_dir(parent, expected_uid) {
        return None;
    }
    let dir = parent.join(name);
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => Some(dir),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            is_trusted_private_dir(&dir, expected_uid).then_some(dir)
        }
        Err(_) => None,
    }
}

/// Creates a unique, kernel-enforced `0700` process-private temporary directory via `mkdtemp`,
/// avoiding any predictable shared `/tmp` path when `XDG_RUNTIME_DIR` is unavailable.
fn create_private_temp_dir(base_tmp: &Path) -> Option<PathBuf> {
    let template_path = base_tmp.join("crosspaste-sounds-XXXXXX");
    let c_template = CString::new(template_path.as_os_str().as_bytes()).ok()?;
    let mut raw = c_template.into_bytes_with_nul();
    // SAFETY: `raw` is a mutable NUL-terminated buffer ending in `XXXXXX` as required by `mkdtemp`.
    let ptr = unsafe { libc::mkdtemp(raw.as_mut_ptr().cast::<libc::c_char>()) };
    if ptr.is_null() {
        return None;
    }
    raw.pop(); // strip trailing NUL
    let created = PathBuf::from(std::ffi::OsString::from_vec(raw));
    is_trusted_private_dir(&created, current_euid()).then_some(created)
}

fn resolve_private_sound_cache_dir() -> Option<PathBuf> {
    let uid = current_euid();
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime.is_empty()
        && let Some(dir) = ensure_private_subdir(Path::new(&runtime), "crosspaste-sounds", uid)
    {
        return Some(dir);
    }
    create_private_temp_dir(&std::env::temp_dir())
}

fn ensure_cached_wav(effect: SoundEffect) -> Option<PathBuf> {
    let dir = PRIVATE_CACHE_DIR
        .get_or_init(resolve_private_sound_cache_dir)
        .as_ref()?;
    let uid = current_euid();
    if !is_trusted_private_dir(dir, uid) {
        return None;
    }

    let path = dir.join(effect.cache_file_name());
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if meta.file_type().is_file() && meta.uid() == uid && (meta.mode() & 0o022) == 0 {
            return Some(path);
        }
        // Unexpected file type/ownership inside cache dir: refuse to use or overwrite it.
        return None;
    }

    let wav = synthesize_wav(effect);
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(&path).ok()?;
            return (meta.file_type().is_file() && meta.uid() == uid && (meta.mode() & 0o022) == 0)
                .then_some(path);
        }
        Err(_) => return None,
    };
    if file.write_all(&wav).is_err() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(path)
}

/// Synthesizes a clean, softly enveloped 16-bit mono PCM WAV for `effect`.
pub fn synthesize_wav(effect: SoundEffect) -> Vec<u8> {
    let notes: &[(f32, u32, f32)] = match effect {
        // (frequency_hz, duration_ms, amplitude)
        SoundEffect::Error => &[(220.0, 90, 0.28), (165.0, 120, 0.24)],
        SoundEffect::Success => &[(523.25, 70, 0.22), (659.25, 110, 0.22)],
        SoundEffect::EnablePasteboardListening => &[(659.25, 65, 0.20), (880.0, 105, 0.22)],
        SoundEffect::DisablePasteboardListening => &[(440.0, 65, 0.20), (329.63, 95, 0.18)],
    };

    let mut samples: Vec<i16> = Vec::new();
    for &(freq, dur_ms, amp) in notes {
        let count = ((SAMPLE_RATE as u64 * u64::from(dur_ms)) / 1000) as usize;
        let attack = (count / 10).max(1);
        for i in 0..count {
            let t = i as f32 / SAMPLE_RATE as f32;
            let env = if i < attack {
                i as f32 / attack as f32
            } else {
                let progress = (i - attack) as f32 / (count - attack).max(1) as f32;
                (1.0 - progress).powf(1.6)
            };
            // Fundamental + subtle soft 2nd harmonic for pleasant chime warmth
            let wave = (2.0 * PI * freq * t).sin() * 0.85 + (4.0 * PI * freq * t).sin() * 0.15;
            let val = (wave * amp * env * f32::from(i16::MAX))
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
            samples.push(val);
        }
    }

    encode_pcm16_mono_wav(SAMPLE_RATE, &samples)
}

fn encode_pcm16_mono_wav(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM audio format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesize_wav_produces_valid_pcm16_header_and_payload_for_all_effects() {
        for effect in [
            SoundEffect::Error,
            SoundEffect::Success,
            SoundEffect::EnablePasteboardListening,
            SoundEffect::DisablePasteboardListening,
        ] {
            let wav = synthesize_wav(effect);
            assert!(wav.len() > 44);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(&wav[36..40], b"data");
            let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
            let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
            assert_eq!(riff_len + 8, wav.len());
            assert_eq!(data_len + 44, wav.len());
        }
    }

    #[test]
    fn notification_kind_maps_to_expected_sound_effect() {
        assert_eq!(
            SoundEffect::from_notification(NotificationMessageType::Error),
            Some(SoundEffect::Error)
        );
        assert_eq!(
            SoundEffect::from_notification(NotificationMessageType::Success),
            Some(SoundEffect::Success)
        );
        assert_eq!(
            SoundEffect::from_notification(NotificationMessageType::Info),
            None
        );
        assert_eq!(
            SoundEffect::from_notification(NotificationMessageType::Warning),
            None
        );
    }

    #[test]
    fn create_private_temp_dir_creates_0700_owned_directory_and_rejects_symlinks() {
        let base = std::env::temp_dir();
        let private_dir = create_private_temp_dir(&base).expect("mkdtemp should succeed");
        let meta = std::fs::symlink_metadata(&private_dir).unwrap();
        assert!(meta.file_type().is_dir());
        assert_eq!(meta.uid(), current_euid());
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert!(is_trusted_private_dir(&private_dir, current_euid()));

        // A symlink pointing at the private directory must be rejected as untrusted.
        let link = private_dir.join("symlink-cache");
        std::os::unix::fs::symlink(&private_dir, &link).unwrap();
        assert!(!is_trusted_private_dir(&link, current_euid()));

        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir(&private_dir);
    }
}
