// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The sounds of notifications and of the bell. A thread plays them one
//! after the other; what comes while one is heard is left out, so that a
//! flood of messages stays bearable.

use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};

use orbit_system::tone::scale::{A5, B5, D6, E5, FIS5};
use orbit_system::tone::{self, Note};

#[derive(Debug, Clone, PartialEq)]
pub enum Sound {
    Message,
    Critical,
    Bell,
    Cue(u32),
    /// A file the program brought along.
    File(PathBuf),
}

impl Sound {
    fn name(&self) -> &'static str {
        match self {
            Sound::Message | Sound::File(_) => "message",
            Sound::Critical => "critical",
            Sound::Bell => "bell",
            Sound::Cue(1) => "level",
            Sound::Cue(2) => "rise",
            Sound::Cue(3) => "fall",
            Sound::Cue(4) => "glass",
            Sound::Cue(6) => "shutter",
            Sound::Cue(7) => "welcome",
            Sound::Cue(_) => "soft",
        }
    }

    fn notes(&self) -> Vec<Note> {
        let note = |pitch, start, length| Note {
            pitch,
            start,
            length,
        };
        match self {
            // Up a fourth: something came in.
            Sound::Message | Sound::File(_) => {
                vec![note(A5, 0.0, 0.35), note(D6, 0.09, 0.6)]
            }
            Sound::Critical => vec![
                note(B5, 0.0, 0.3),
                note(FIS5, 0.16, 0.3),
                note(B5, 0.32, 0.6),
            ],
            Sound::Cue(id) => tone::cue(*id),
            Sound::Bell => vec![note(E5, 0.0, 0.25)],
        }
    }
}

pub struct Chime(Option<SyncSender<(Sound, f64)>>);

impl Chime {
    pub fn new() -> Self {
        let (tx, rx) = sync_channel::<(Sound, f64)>(0);
        let spawned = std::thread::Builder::new()
            .name("chime".into())
            .spawn(move || {
                while let Ok((sound, volume)) = rx.recv() {
                    let played = match &sound {
                        Sound::File(file) => tone::play(file, volume),
                        _ => false,
                    };
                    if !played {
                        if let Some(file) = own(&sound) {
                            tone::play(&file, volume);
                        }
                    }
                }
            });
        if let Err(e) = &spawned {
            tracing::warn!(error = %e, "no sounds");
        }
        Self(spawned.is_ok().then_some(tx))
    }

    /// Plays `sound`, unless one is still heard.
    pub fn play(&self, sound: Sound, percent: u32) {
        if matches!(sound, Sound::Cue(0)) {
            return;
        }
        if let Some(tx) = self.0.as_ref().filter(|_| percent > 0) {
            let _ = tx.try_send((sound, f64::from(percent) / 100.0));
        }
    }
}

impl Default for Chime {
    fn default() -> Self {
        Self::new()
    }
}

/// The file of a sound, written when it is first needed in a session.
fn own(sound: &Sound) -> Option<PathBuf> {
    let dir = crate::bridge::socket_path()?.parent()?.to_path_buf();
    let file = dir.join(format!("sound-{}.wav", sound.name()));
    if !file.exists() {
        let data = tone::wave(&tone::chime(&sound.notes(), 0.5));
        let fresh = file.with_extension("new");
        std::fs::write(&fresh, data)
            .and_then(|()| std::fs::rename(&fresh, &file))
            .ok()?;
    }
    Some(file)
}
