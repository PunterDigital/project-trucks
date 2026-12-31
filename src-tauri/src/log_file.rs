//! The app's log file (#7611): `%LOCALAPPDATA%\co.shaypunter.projecttrucks\logs\projecttrucks.log`,
//! or `<data dir>\logs` when the data dir is moved. A release build has no console, so without it
//! a refused update or a failed write left no trace.
//!
//! The file gets `info` and up, whatever `RUST_LOG` says: that variable is for the console, and
//! at `debug` the HTTP crates write about their requests. Nothing logs the Hub token
//! (`e2e/hub.spec.ts` checks the file).
//!
//! At [`MAX_BYTES`] the file becomes `projecttrucks.1.log`, the one before it `.2.log`, and the
//! oldest goes: at most three files.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::filter::{EnvFilter, LevelFilter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, Layer};

const MAX_BYTES: u64 = 1024 * 1024;
const OLD_FILES: u32 = 2;

/// Logs to stderr, and to a file in `dir`. A file that can't be opened never stops the app.
pub fn init(dir: Option<PathBuf>) {
    let file = dir.map(|d| RotatingFile::open(&d, MAX_BYTES));
    let (file, problem) = match file {
        Some(Ok(f)) => (Some(f), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    };
    let console = fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")));
    let file = file.map(|f| {
        fmt::layer()
            .with_ansi(false)
            .with_writer(Mutex::new(f))
            .with_filter(LevelFilter::INFO)
    });
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .init();
    if let Some(error) = problem {
        tracing::warn!(%error, "could not open the log file");
    }
}

struct RotatingFile {
    dir: PathBuf,
    max: u64,
    /// `None` only when opening a new file after a rotation failed; the next write tries again.
    file: Option<File>,
    size: u64,
}

impl RotatingFile {
    fn open(dir: &Path, max: u64) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut log = RotatingFile {
            dir: dir.to_path_buf(),
            max,
            file: None,
            size: 0,
        };
        log.reopen()?;
        Ok(log)
    }

    /// `projecttrucks.log`, or the `n`th older one.
    fn path(&self, n: u32) -> PathBuf {
        self.dir.join(match n {
            0 => "projecttrucks.log".to_string(),
            n => format!("projecttrucks.{n}.log"),
        })
    }

    fn reopen(&mut self) -> std::io::Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path(0))?;
        self.size = file.metadata()?.len();
        self.file = Some(file);
        Ok(())
    }

    fn rotate(&mut self) {
        self.file = None;
        for n in (0..OLD_FILES).rev() {
            // Replaces an older one. A failure only means the file grows on.
            let _ = std::fs::rename(self.path(n), self.path(n + 1));
        }
    }
}

impl Write for RotatingFile {
    /// tracing writes one whole line per call, so a line never spans two files.
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        if self.size > 0 && self.size + line.len() as u64 > self.max {
            self.rotate();
        }
        if self.file.is_none() {
            self.reopen()?;
        }
        let file = self.file.as_mut().expect("opened above");
        file.write_all(line)?;
        self.size += line.len() as u64;
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_stays_small_and_keeps_the_newest_lines() {
        let dir = std::env::temp_dir().join(format!("pt-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut log = RotatingFile::open(&dir, 100).unwrap();
            for n in 0..50 {
                log.write_all(format!("line {n:02} {}\n", "x".repeat(20)).as_bytes())
                    .unwrap();
            }
        }
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                assert!(e.metadata().unwrap().len() <= 100);
                e.file_name().into_string().unwrap()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "projecttrucks.1.log",
                "projecttrucks.2.log",
                "projecttrucks.log"
            ]
        );
        let newest = std::fs::read_to_string(dir.join("projecttrucks.log")).unwrap();
        assert!(newest.contains("line 49"), "{newest}");
        assert!(newest.starts_with("line "), "whole lines only");

        // The next start goes on in the same file.
        let before = newest.len() as u64;
        let mut log = RotatingFile::open(&dir, 1000).unwrap();
        assert_eq!(log.size, before);
        log.write_all(b"next start\n").unwrap();
        drop(log);
        let text = std::fs::read_to_string(dir.join("projecttrucks.log")).unwrap();
        assert!(text.contains("line 49") && text.ends_with("next start\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
