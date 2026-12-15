//! Sound clips. Each one is a `pw-play` process: an ordinary playback stream
//! that goes to the default output. When apps recording a microphone should
//! hear it too, `audio.rs` adds links from that stream into their inputs. No
//! device is created and nothing is moved.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// `node.name` prefix of a clip that apps recording a microphone also hear.
pub const MIC_PREFIX: &str = "pipeq-mic-";
const LOCAL_PREFIX: &str = "pipeq-sound-";
/// Clips that may play at once; a held hotkey must not pile them up.
const MAX_PLAYING: usize = 8;
pub const MAX_VOLUME: f64 = 150.0;
/// Shortcut id of "Stop all".
pub const STOP_ID: &str = "stop";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    pub name: String,
    pub path: PathBuf,
    /// Percent.
    #[serde(default = "full")]
    pub volume: f64,
    /// Id of its global shortcut, if it has one; the desktop keeps the keys
    /// under it, so it stays when the sound is renamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
}

fn full() -> f64 {
    100.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Soundboard {
    /// Whether apps recording a microphone hear the clips.
    pub to_mic: bool,
    pub sounds: Vec<Sound>,
}

impl Default for Soundboard {
    fn default() -> Self {
        Self {
            to_mic: true,
            sounds: Vec::new(),
        }
    }
}

impl Soundboard {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn normalize(&mut self) {
        let mut ids = HashSet::from([STOP_ID.to_string()]);
        for s in &mut self.sounds {
            // Two sounds cannot share an id.
            s.shortcut = s
                .shortcut
                .take()
                .filter(|id| !id.is_empty() && ids.insert(id.clone()));
            s.volume = if s.volume.is_finite() {
                s.volume.clamp(0.0, MAX_VOLUME)
            } else {
                full()
            };
        }
    }

    pub fn find(&self, name: &str) -> Option<&Sound> {
        self.sounds.iter().find(|s| s.name == name)
    }

    /// The global shortcuts to bind: one per sound that asks for it, and one
    /// to stop them when any does.
    pub fn bindings(&self) -> Vec<(String, String)> {
        let mut list: Vec<_> = self
            .sounds
            .iter()
            .filter_map(|s| Some((s.shortcut.clone()?, format!("Play {}", s.name))))
            .collect();
        if !list.is_empty() {
            list.push((STOP_ID.into(), "Stop all sounds".into()));
        }
        list
    }

    /// `wanted`, or with a number added if a sound already has that name.
    pub fn free_name(&self, wanted: &str) -> String {
        let wanted = match wanted.trim() {
            "" => "Sound",
            w => w,
        };
        let mut name = wanted.to_string();
        let mut n = 2;
        while self.find(&name).is_some() {
            name = format!("{wanted} {n}");
            n += 1;
        }
        name
    }

    /// Adds a file, named after it unless `name` is given. Returns the name.
    pub fn add(&mut self, path: PathBuf, name: Option<&str>) -> String {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = self.free_name(name.unwrap_or(&stem));
        self.sounds.push(Sound {
            name: name.clone(),
            path,
            volume: full(),
            shortcut: None,
        });
        name
    }
}

/// The clips now playing. Dropping it stops them.
#[derive(Default)]
pub struct Players {
    playing: Vec<Child>,
    started: u64,
}

impl Players {
    pub fn play(&mut self, sound: &Sound, to_mic: bool) -> Result<()> {
        self.reap();
        if self.playing.len() >= MAX_PLAYING {
            bail!("{MAX_PLAYING} sounds are already playing");
        }
        check(&sound.path)?;
        self.started += 1;
        let prefix = if to_mic { MIC_PREFIX } else { LOCAL_PREFIX };
        let node = format!("{prefix}{}-{}", std::process::id(), self.started);
        let child = Command::new("pw-play")
            .arg("-P")
            .arg(format!("{{ node.name = {node} application.name = PipeQ }}"))
            .arg(format!("--volume={}", sound.volume / 100.0))
            .arg("--")
            .arg(&sound.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .context("could not run pw-play")?;
        self.playing.push(child);
        Ok(())
    }

    /// Forgets the clips that have ended.
    pub fn reap(&mut self) {
        self.playing
            .retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }

    pub fn stop(&mut self) {
        for mut c in self.playing.drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Players {
    fn drop(&mut self) {
        self.stop();
    }
}

/// That the file is there; `pw-play` reports a format it cannot read.
pub fn check(path: &Path) -> Result<()> {
    if !path.is_file() {
        bail!("{} is not a file", path.display());
    }
    Ok(())
}

/// Which of an app's inputs a clip output feeds: the same channel, or every
/// one when either side is mono or unnamed.
pub fn channels_match(out: &str, input: &str) -> bool {
    let sided = |c: &str| c.ends_with('L') || c.ends_with('R');
    out == input || !sided(out) || !sided(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_unique() {
        let mut b = Soundboard::default();
        assert_eq!(b.add("/a/horn.wav".into(), None), "horn");
        assert_eq!(b.add("/b/horn.ogg".into(), None), "horn 2");
        assert_eq!(b.add("/c/x.wav".into(), Some("horn")), "horn 3");
        assert_eq!(b.free_name("  "), "Sound");
    }

    #[test]
    fn shortcuts_follow_the_sounds() {
        let mut b = Soundboard::default();
        b.add("/a.wav".into(), None);
        b.add("/b.wav".into(), None);
        assert!(b.bindings().is_empty());
        b.sounds[0].shortcut = Some("x".into());
        b.sounds[1].shortcut = Some("x".into());
        b.normalize();
        assert_eq!(b.sounds[1].shortcut, None);
        let ids: Vec<_> = b.bindings().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["x", STOP_ID]);
    }

    #[test]
    fn channels_pair_up() {
        assert!(channels_match("FL", "FL"));
        assert!(!channels_match("FL", "FR"));
        assert!(channels_match("MONO", "FR"));
        assert!(channels_match("FR", "MONO"));
        assert!(channels_match("FL", ""));
    }

    #[test]
    fn config_round_trips_and_clamps() {
        let text = "[[soundboard.sounds]]\nname = \"a\"\npath = \"/a.wav\"\nvolume = 900.0\n";
        let mut c: crate::config::Config = toml::from_str(text).unwrap();
        assert!(c.soundboard.to_mic);
        c.soundboard.normalize();
        assert_eq!(c.soundboard.sounds[0].volume, MAX_VOLUME);
        let out = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<crate::config::Config>(&out).unwrap(), c);
        // A config without sounds stays as it was.
        let empty = toml::to_string_pretty(&crate::config::Config::default()).unwrap();
        assert!(!empty.contains("soundboard"));
    }
}
