// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Short sounds made here instead of shipped as files. The tools of
//! PipeWire play them.

use std::path::Path;
use std::process::{Command, Stdio};

pub const RATE: u32 = 48_000;

/// A note: pitch in Hertz, when it starts and how long it rings, in
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    pub pitch: f64,
    pub start: f64,
    pub length: f64,
}

/// Samples of notes struck like a small bell: a soft start that fades
/// away, with a little of the octave above.
pub fn chime(notes: &[Note], loudness: f64) -> Vec<[i16; 2]> {
    let end = notes.iter().map(|n| n.start + n.length).fold(0.0, f64::max);
    let count = (end * f64::from(RATE)).ceil() as usize;
    (0..count)
        .map(|i| {
            let t = i as f64 / f64::from(RATE);
            let mut sum = 0.0;
            for n in notes {
                let at = t - n.start;
                if at < 0.0 || at >= n.length {
                    continue;
                }
                let turn = at * n.pitch * std::f64::consts::TAU;
                let fade = (1.0 - at / n.length).powi(3) * (at / 0.004).min(1.0);
                sum += (turn.sin() + 0.25 * (2.0 * turn).sin()) * fade;
            }
            let value = (sum * loudness).clamp(-1.0, 1.0);
            [(value * f64::from(i16::MAX)) as i16; 2]
        })
        .collect()
}

/// The sound as the contents of a stereo WAV file.
pub fn wave(frames: &[[i16; 2]]) -> Vec<u8> {
    let size = (frames.len() * 4) as u32;
    let mut out = Vec::with_capacity(size as usize + 44);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 4).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(
        frames
            .iter()
            .flat_map(|[l, r]| [l.to_le_bytes(), r.to_le_bytes()])
            .flatten(),
    );
    out
}

/// Plays a sound file on the default device with a volume from 0 to 1;
/// blocks until it is over. Returns whether it was played.
pub fn play(file: &Path, volume: f64) -> bool {
    Command::new("pw-play")
        .arg(format!("--volume={:.3}", volume.clamp(0.0, 1.0)))
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The notes every sound of the desktop is made of: D major without its
/// fourth and seventh. Whatever sounds together or shortly after one
/// another then fits, a notification over a device cue as well.
pub mod scale {
    pub const A4: f64 = 440.0;
    pub const D5: f64 = 587.33;
    pub const E5: f64 = 659.26;
    pub const FIS5: f64 = 739.99;
    pub const A5: f64 = 880.0;
    pub const B5: f64 = 987.77;
    pub const D6: f64 = 1174.66;
    pub const FIS6: f64 = 1479.98;
}

/// The highest number [`cue`] knows.
pub const CUES: u32 = 7;

/// Short system sounds shared by the shell and the settings preview.
/// 0 is silence.
pub fn cue(id: u32) -> Vec<Note> {
    use scale::*;
    let note = |pitch, start, length| Note {
        pitch,
        start,
        length,
    };
    match id {
        // Pulse.
        1 => vec![note(FIS5, 0.0, 0.105)],
        // Rising and falling: a fifth, up or down.
        2 => vec![note(D5, 0.0, 0.16), note(A5, 0.075, 0.22)],
        3 => vec![note(A5, 0.0, 0.16), note(D5, 0.075, 0.22)],
        // Glass.
        4 => vec![note(B5, 0.0, 0.24), note(FIS6, 0.04, 0.19)],
        // Soft.
        5 => vec![note(A4, 0.0, 0.23)],
        // Shutter: two quick taps, like a camera.
        6 => vec![note(FIS6, 0.0, 0.06), note(D6, 0.055, 0.11)],
        // Welcome: the chord of the key, bottom to top.
        7 => vec![
            note(D5, 0.0, 0.34),
            note(FIS5, 0.1, 0.34),
            note(A5, 0.2, 0.34),
            note(D6, 0.3, 0.62),
        ],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_short_and_silence_is_explicit() {
        assert!(cue(0).is_empty());
        assert!(cue(CUES + 1).is_empty());
        for id in 1..=CUES {
            let samples = chime(&cue(id), 0.5);
            // Only the welcome is a small melody.
            let limit = if id == 7 {
                RATE as usize
            } else {
                RATE as usize / 3
            };
            assert!(samples.len() < limit, "{id}");
            assert!(samples.iter().any(|s| s[0] != 0));
        }
    }

    #[test]
    fn every_cue_stays_in_the_key() {
        use scale::*;
        let key = [A4, D5, E5, FIS5, A5, B5, D6, FIS6];
        for id in 1..=CUES {
            for n in cue(id) {
                assert!(key.contains(&n.pitch), "cue {id}: {}", n.pitch);
            }
        }
    }

    #[test]
    fn a_chime_starts_and_ends_silent() {
        let note = Note {
            pitch: 880.0,
            start: 0.0,
            length: 0.2,
        };
        let frames = chime(&[note], 0.5);
        assert_eq!(frames.len(), 9600);
        assert_eq!(frames[0], [0, 0]);
        assert!(frames.iter().any(|f| f[0].abs() > 5000));
        assert!(frames[9590..].iter().all(|f| f[0].abs() < 10));
        let file = wave(&frames);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(file.len(), 44 + frames.len() * 4);
    }
}
