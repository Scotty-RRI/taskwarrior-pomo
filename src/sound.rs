//! A tiny self-contained "phase complete" chime for the Pomodoro timer.
//!
//! Rather than pulling in an audio-decoding/playback crate (`rodio`/`cpal`),
//! which drags in ALSA/CoreAudio/WASAPI bindings just to make one short beep,
//! this synthesizes a small WAV file in pure Rust and hands it to whatever
//! sound player the OS already has -- the same "shell out to an external
//! program" pattern the app already uses for `task` itself.

use std::{
  path::{Path, PathBuf},
  process::{Command, Stdio},
  sync::OnceLock,
};

use log::warn;

const SAMPLE_RATE: u32 = 44_100;

/// Plays the phase-change chime in the background. Silently does nothing if
/// the chime file can't be created or no suitable player is found -- a
/// missing sound is not worth interrupting the timer over.
pub fn play_phase_chime() {
  static CHIME_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
  let path = CHIME_PATH.get_or_init(|| match write_chime_file() {
    Ok(path) => Some(path),
    Err(e) => {
      warn!("Could not prepare pomodoro chime sound: {e}");
      None
    }
  });
  if let Some(path) = path {
    play_file(path);
  }
}

fn write_chime_file() -> std::io::Result<PathBuf> {
  let path = std::env::temp_dir().join("taskwarrior-tui-pomo-chime.wav");
  if !path.exists() {
    let samples = synth_chime();
    std::fs::write(&path, encode_wav(&samples))?;
  }
  Ok(path)
}

/// Synthesizes a soft two-note ascending chime (like a gentle doorbell): each
/// note is a sine tone plus a quiet second harmonic for a bell-like timbre,
/// with a fast attack and an exponential decay tail.
fn synth_chime() -> Vec<i16> {
  const DURATION_SECS: f64 = 1.0;
  const NOTES: [(f64, f64, f64); 2] = [
    // (frequency Hz, start time secs, decay time-constant secs)
    (880.00, 0.00, 0.35),  // A5
    (1318.51, 0.11, 0.45), // E6 (perfect fifth above)
  ];
  const ATTACK_SECS: f64 = 0.006;

  let n = (SAMPLE_RATE as f64 * DURATION_SECS) as usize;
  let mut buf = vec![0.0f64; n];

  for &(freq, start, tau) in &NOTES {
    let start_sample = (start * f64::from(SAMPLE_RATE)) as usize;
    for (i, sample) in buf.iter_mut().enumerate().skip(start_sample) {
      let t = (i - start_sample) as f64 / f64::from(SAMPLE_RATE);
      let attack = (t / ATTACK_SECS).min(1.0);
      let decay = (-t / tau).exp();
      let envelope = attack * decay;
      let tone = (std::f64::consts::TAU * freq * t).sin() * 0.75 + (std::f64::consts::TAU * freq * 2.0 * t).sin() * 0.15;
      *sample += tone * envelope;
    }
  }

  let peak = buf.iter().fold(0.0f64, |max, &s| max.max(s.abs())).max(1e-9);
  let scale = 0.6 * f64::from(i16::MAX) / peak;
  buf.into_iter().map(|s| (s * scale).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16).collect()
}

/// Encodes mono 16-bit PCM samples as a minimal WAV file.
fn encode_wav(samples: &[i16]) -> Vec<u8> {
  let num_channels: u16 = 1;
  let bits_per_sample: u16 = 16;
  let byte_rate = SAMPLE_RATE * u32::from(num_channels) * u32::from(bits_per_sample) / 8;
  let block_align = num_channels * bits_per_sample / 8;
  let data_len = (samples.len() * 2) as u32;

  let mut buf = Vec::with_capacity(44 + samples.len() * 2);
  buf.extend_from_slice(b"RIFF");
  buf.extend_from_slice(&(36 + data_len).to_le_bytes());
  buf.extend_from_slice(b"WAVE");
  buf.extend_from_slice(b"fmt ");
  buf.extend_from_slice(&16u32.to_le_bytes());
  buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
  buf.extend_from_slice(&num_channels.to_le_bytes());
  buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
  buf.extend_from_slice(&byte_rate.to_le_bytes());
  buf.extend_from_slice(&block_align.to_le_bytes());
  buf.extend_from_slice(&bits_per_sample.to_le_bytes());
  buf.extend_from_slice(b"data");
  buf.extend_from_slice(&data_len.to_le_bytes());
  for s in samples {
    buf.extend_from_slice(&s.to_le_bytes());
  }
  buf
}

/// Spawns a platform sound player pointed at `path` and does not wait for it,
/// so playback never blocks the UI.
fn play_file(path: &Path) {
  fn spawn(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
  }

  #[cfg(target_os = "macos")]
  {
    spawn("afplay", &[&path.to_string_lossy()]);
  }

  #[cfg(target_os = "windows")]
  {
    let ps = format!("(New-Object Media.SoundPlayer '{}').PlaySync();", path.display());
    spawn("powershell", &["-NoProfile", "-Command", &ps]);
  }

  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    // Try common Linux/BSD players in order of preference; each spawn attempt
    // is cheap and instant if the binary is missing (ENOENT).
    let path_str = path.to_string_lossy();
    let played = spawn("paplay", &[&path_str])
      || spawn("pw-play", &[&path_str])
      || spawn("aplay", &["-q", &path_str])
      || spawn("afplay", &[&path_str]);

    // Last resort for WSL: no native player found, but `powershell.exe` is
    // reachable via WSL interop and can play sound through Windows -- it
    // just needs a `\\wsl.localhost\...` path, not the raw Linux one.
    if !played
      && let Ok(output) = Command::new("wslpath").arg("-w").arg(path).output()
      && output.status.success()
    {
      let win_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
      let ps = format!("(New-Object Media.SoundPlayer '{win_path}').PlaySync();");
      spawn("powershell.exe", &["-NoProfile", "-Command", &ps]);
    }
  }
}
