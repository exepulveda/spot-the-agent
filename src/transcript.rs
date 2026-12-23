//! Saves the course of a finished game.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::engine::Record;

/// Writes the record to a new file in `directory` and returns its path.
///
/// # Errors
///
/// Fails if the directory can't be created or the file can't be written.
pub fn save(record: &Record, directory: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let path = directory.join(format!("game-{stamp}.txt"));
    let mut text = record.lines.join("\n");
    if !record.agent_failures.is_empty() {
        text.push_str("\n\nTurns an agent lost to a technical problem:\n");
        text.push_str(&record.agent_failures.join("\n"));
    }
    text.push('\n');
    fs::write(&path, text)?;
    Ok(path)
}
