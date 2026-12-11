//! Named presets: a device's sound (preamp, bands, effects) saved as a TOML file
//! in `~/.config/pipeq/presets/`, loadable onto any device and shareable.

use crate::config::{self, Profile};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const MAX_NAME: usize = 64;

/// Turns a user's text into a safe file stem. Letters, digits, space, `-` and `_`
/// stay; anything else (`/`, `\`, `.`, control characters) becomes `_`.
/// Leading dots and spaces cannot occur, so the result is never hidden or a path.
pub fn sanitize(name: &str) -> Result<String> {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(MAX_NAME)
        .collect();
    let clean = clean.trim().to_string();
    if clean.is_empty() || clean.chars().all(|c| c == '_') {
        bail!("the preset needs a name with letters or digits");
    }
    Ok(clean)
}

pub fn dir() -> PathBuf {
    config::config_home().join("pipeq/presets")
}

fn file(dir: &Path, name: &str) -> Result<PathBuf> {
    Ok(dir.join(format!("{}.toml", sanitize(name)?)))
}

/// The sound of a profile: not the device's label or its on/off switch.
fn sound(p: &Profile) -> Profile {
    Profile {
        label: String::new(),
        enabled: true,
        ..p.clone()
    }
}

/// Saves under the sanitised name, replacing a preset of that name. Returns the name.
pub fn save_in(dir: &Path, name: &str, profile: &Profile) -> Result<String> {
    let path = file(dir, name)?;
    let mut p = sound(profile);
    p.normalize();
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, toml::to_string_pretty(&p)?)?;
    std::fs::rename(&tmp, &path)?;
    sanitize(name)
}

pub fn read(path: &Path) -> Result<Profile> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let mut p: Profile =
        toml::from_str(&text).with_context(|| format!("invalid preset {}", path.display()))?;
    p.normalize();
    Ok(sound(&p))
}

pub fn load_from(dir: &Path, name: &str) -> Result<Profile> {
    let path = file(dir, name)?;
    if !path.exists() {
        bail!("no preset named {name}; see `pipeq preset list`");
    }
    read(&path)
}

/// Puts a preset's sound into a device profile, keeping its label, and switches it on.
pub fn apply(preset: &Profile, target: &mut Profile) {
    *target = Profile {
        label: std::mem::take(&mut target.label),
        ..sound(preset)
    };
}

pub fn list_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            (path.extension()? == "toml").then_some(())?;
            path.file_stem()?.to_str().map(str::to_string)
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

pub fn delete_in(dir: &Path, name: &str) -> Result<()> {
    let path = file(dir, name)?;
    std::fs::remove_file(&path).with_context(|| format!("no preset named {name}"))
}

/// Copies a preset to a file of the user's choice.
pub fn export_from(dir: &Path, name: &str, dest: &Path) -> Result<()> {
    let p = load_from(dir, name)?;
    std::fs::write(dest, toml::to_string_pretty(&p)?)
        .with_context(|| format!("could not write {}", dest.display()))
}

/// Reads a shared preset file and stores it. The name defaults to the file's name.
pub fn import_into(dir: &Path, src: &Path, name: Option<&str>) -> Result<String> {
    let p = read(src)?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    save_in(dir, name.unwrap_or(stem), &p)
}

pub fn save(name: &str, profile: &Profile) -> Result<String> {
    save_in(&dir(), name, profile)
}
pub fn load(name: &str) -> Result<Profile> {
    load_from(&dir(), name)
}
pub fn list() -> Vec<String> {
    list_in(&dir())
}
pub fn delete(name: &str) -> Result<()> {
    delete_in(&dir(), name)
}
pub fn export(name: &str, dest: &Path) -> Result<()> {
    export_from(&dir(), name, dest)
}
pub fn import(src: &Path, name: Option<&str>) -> Result<String> {
    import_into(&dir(), src, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pipeq-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn names_cannot_escape_the_directory() {
        for bad in ["../../etc/passwd", "..", "a/b", "a\\b", ".hidden", "x\0y"] {
            let s = sanitize(bad).unwrap_or_default();
            assert!(!s.contains(['/', '\\', '.', '\0']), "{bad} -> {s}");
        }
        assert_eq!(sanitize("../../x").unwrap(), "______x");
        assert!(sanitize("").is_err());
        assert!(sanitize("..").is_err());
        assert!(sanitize("   ").is_err());
        assert_eq!(sanitize("  Warm bass-1 ").unwrap(), "Warm bass-1");
        assert!(sanitize(&"a".repeat(500)).unwrap().len() <= MAX_NAME);
    }

    #[test]
    fn traversal_name_stays_inside() {
        let dir = temp("trav");
        let p = file(&dir, "../../evil").unwrap();
        assert_eq!(p.parent().unwrap(), dir);
    }

    #[test]
    fn save_load_round_trip() {
        let dir = temp("rt");
        let mut p = Profile::default();
        p.studio();
        p.label = "My mic".into();
        p.enabled = false;
        let name = save_in(&dir, "Studio / v1", &p).unwrap();
        assert_eq!(name, "Studio _ v1");
        let loaded = load_from(&dir, "Studio / v1").unwrap();
        assert_eq!(loaded.bands, p.bands);
        assert_eq!(loaded.compressor, p.compressor);
        assert!(loaded.label.is_empty() && loaded.enabled);
        assert_eq!(list_in(&dir), vec!["Studio _ v1"]);

        // Applying keeps the device's label and switches it on.
        let mut target = Profile {
            label: "Desk mic".into(),
            enabled: false,
            preamp: 5.0,
            ..Default::default()
        };
        apply(&loaded, &mut target);
        assert_eq!((target.label.as_str(), target.enabled), ("Desk mic", true));
        assert_eq!(target.bands, p.bands);
        assert_eq!(target.preamp, 0.0);

        delete_in(&dir, "Studio / v1").unwrap();
        assert!(list_in(&dir).is_empty());
        assert!(load_from(&dir, "Studio / v1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_and_import_share_a_file() {
        let dir = temp("share");
        let other = temp("share2");
        let p = Profile {
            preamp: -3.0,
            bands: vec![Default::default()],
            ..Default::default()
        };
        save_in(&dir, "bass", &p).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = other.join("bass.toml");
        export_from(&dir, "bass", &file).unwrap();
        let name = import_into(&other.join("presets"), &file, None).unwrap();
        assert_eq!(name, "bass");
        assert_eq!(
            load_from(&other.join("presets"), "bass").unwrap().preamp,
            -3.0
        );
        std::fs::write(other.join("bad.toml"), "bands = 3").unwrap();
        assert!(import_into(&dir, &other.join("bad.toml"), None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }
}
