//! "Start at login" through an XDG autostart entry.

use crate::config::config_home;
use anyhow::Result;
use std::path::PathBuf;

fn path() -> PathBuf {
    config_home().join("autostart/pipeq.desktop")
}

pub fn enabled() -> bool {
    path().exists()
}

pub fn set(on: bool) -> Result<()> {
    let path = path();
    if !on {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    // Absolute path: ~/.local/bin is not always on the login session's PATH.
    let exe = std::env::current_exe()?;
    std::fs::create_dir_all(config_home().join("autostart"))?;
    std::fs::write(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=PipeQ\nExec=\"{}\"\nTerminal=false\n",
            exe.display()
        ),
    )?;
    Ok(())
}
