// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! A test tone for one loudspeaker, and how loud the microphone hears.
//! Playing and recording is left to the tools of PipeWire.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use orbit_i18n::tr;
use orbit_system::tone::scale::{A5, D5, FIS5};
use orbit_system::tone::{self, Note};

/// Samples per second and per measurement of the microphone.
const METER_RATE: usize = 16_000;
const METER_BLOCK: usize = METER_RATE / 15;

/// Loudspeakers a tone can come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    Left,
    Right,
}

/// Three short notes on one side.
fn notes(speaker: Speaker) -> Vec<[i16; 2]> {
    let note = |pitch, start| Note {
        pitch,
        start,
        length: 0.5,
    };
    tone::chime(&[note(D5, 0.0), note(FIS5, 0.3), note(A5, 0.6)], 0.4)
        .into_iter()
        .map(|[value, _]| match speaker {
            Speaker::Left => [value, 0],
            Speaker::Right => [0, value],
        })
        .collect()
}

/// Plays the tone on the default device; blocks until it is over.
pub fn play(speaker: Speaker, cache: &Path) -> Result<(), String> {
    let file = cache.join(match speaker {
        Speaker::Left => "tone-left.wav",
        Speaker::Right => "tone-right.wav",
    });
    std::fs::create_dir_all(cache)
        .and_then(|()| std::fs::write(&file, tone::wave(&notes(speaker))))
        .map_err(|e| e.to_string())?;
    if tone::play(&file, 1.0) {
        Ok(())
    } else {
        Err(tr("Der Testton ließ sich nicht abspielen.").to_owned())
    }
}

pub fn preview(id: u32, volume: u32, cache: &Path) -> Result<(), String> {
    let file = cache.join("orbit-preview.wav");
    std::fs::create_dir_all(cache)
        .and_then(|()| std::fs::write(&file, tone::wave(&tone::chime(&tone::cue(id), 0.5))))
        .map_err(|e| e.to_string())?;
    if tone::play(&file, f64::from(volume) / 100.0) {
        Ok(())
    } else {
        Err(tr("Der Testton ließ sich nicht abspielen.").to_owned())
    }
}

/// Loudness from 0 to 1 the way ears tell it: 60 dB below full is silence.
fn loudness(samples: &[i16]) -> f32 {
    let top = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    if top == 0 {
        return 0.0;
    }
    let decibel = 20.0 * (f32::from(top) / 32_768.0).log10();
    (1.0 + decibel / 60.0).clamp(0.0, 1.0)
}

/// Listens to the default microphone until `on` is taken back, and tells
/// `say` how loud it is. Nothing of it is kept.
pub fn listen(on: Arc<AtomicBool>, say: impl Fn(f32) + Send + 'static) -> std::io::Result<()> {
    let mut child = Command::new("pw-record")
        .args(["--raw", "--format", "s16", "--channels", "1"])
        .args(["--rate", &METER_RATE.to_string(), "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let Some(mut sound) = child.stdout.take() else {
        return Err(std::io::ErrorKind::BrokenPipe.into());
    };
    std::thread::Builder::new()
        .name("microphone".into())
        .spawn(move || {
            let mut block = vec![0u8; METER_BLOCK * 2];
            while on.load(Ordering::Relaxed) && sound.read_exact(&mut block).is_ok() {
                let samples: Vec<i16> = block
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect();
                say(loudness(&samples));
            }
            say(0.0);
            let _ = child.kill();
            let _ = child.wait();
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tone_is_on_one_side_only() {
        let frames = notes(Speaker::Left);
        assert!(frames.iter().any(|f| f[0].abs() > 5000));
        assert!(frames.iter().all(|f| f[1] == 0));
    }

    #[test]
    fn loudness_follows_the_ear() {
        assert_eq!(loudness(&[]), 0.0);
        assert_eq!(loudness(&[0, 0]), 0.0);
        assert!((loudness(&[i16::MIN]) - 1.0).abs() < 1e-6);
        let half = loudness(&[0, 1036, -20]);
        assert!((half - 0.5).abs() < 0.01, "{half}");
    }
}
