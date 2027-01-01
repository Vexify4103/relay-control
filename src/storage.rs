//! Small JSON files that survive a power cut.

use std::{fs, io, path::Path};

use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};

use crate::log_warn;

/// Returns the default when there is no file yet. An unreadable file is kept
/// as `.bad` and replaced.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot read {}", path.display()));
        }
    };
    match serde_json::from_str(&text) {
        Ok(value) => Ok(value),
        Err(error) => {
            let backup = path.with_extension("bad");
            log_warn!(
                "{} is unreadable ({error}). Kept as {} and starting fresh",
                path.display(),
                backup.display()
            );
            fs::rename(path, backup)?;
            Ok(T::default())
        }
    }
}

/// Writes a new file first, so a power cut cannot leave half a file.
pub fn try_save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temporary = path.with_extension("tmp");
    let file = fs::File::create(&temporary)
        .with_context(|| format!("Cannot write {}", temporary.display()))?;
    serde_json::to_writer(&file, value)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    Ok(())
}

/// A full disk must not stop the bot, so errors are only logged.
pub fn save<T: Serialize>(path: &Path, value: &T) {
    if let Err(error) = try_save(path, value) {
        log_warn!("State was not saved: {error:#}");
    }
}
