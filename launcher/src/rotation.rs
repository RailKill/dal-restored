//! Size-based rolling log files shared by the launcher (`launcher.log`,
//! `server.log`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_KEEP: usize = 5;

fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "log".to_string());
    path.with_file_name(format!("{name}.{index}"))
}

pub fn rotate(path: &Path, keep: usize) {
    if keep == 0 {
        let _ = fs::remove_file(path);
        return;
    }
    let _ = fs::remove_file(rotated_path(path, keep));
    for index in (1..keep).rev() {
        let from = rotated_path(path, index);
        let to = rotated_path(path, index + 1);
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    if path.exists() {
        let _ = fs::rename(path, rotated_path(path, 1));
    }
}

/// Rotate `path` before opening if it has already reached `max_bytes`.
pub fn rotate_if_needed(path: &Path, max_bytes: u64, keep: usize) {
    if fs::metadata(path).map(|m| m.len()).unwrap_or(0) >= max_bytes {
        rotate(path, keep);
    }
}

pub struct RotatingFile {
    path: PathBuf,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
    keep: usize,
}

impl RotatingFile {
    pub fn open(path: PathBuf, max_bytes: u64, keep: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        rotate_if_needed(&path, max_bytes, keep);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            file: Some(file),
            written,
            max_bytes,
            keep,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close the old handle before renaming (required on Windows).
        self.file = None;
        rotate(&self.path, self.keep);
        self.file = Some(OpenOptions::new().create(true).append(true).open(&self.path)?);
        self.written = 0;
        Ok(())
    }

    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let bytes = line.len() as u64 + 1;
        if self.written > 0 && self.written.saturating_add(bytes) > self.max_bytes {
            let _ = self.rotate();
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "log file not open"))?;
        writeln!(file, "{line}")?;
        file.flush()?;
        self.written = self.written.saturating_add(bytes);
        Ok(())
    }
}
