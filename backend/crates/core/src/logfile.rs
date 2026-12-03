use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Max size per log file before rotation, in bytes (~32 MiB).
const LOG_FILE_LIMIT: u64 = 32 << 20;

/// A rotating file sink that appends log records to disk.
///
/// Rotates at record boundaries around `LOG_FILE_LIMIT`, retaining one `.1`
/// backup. Open or rotation failures do not stop the sink; a failed retarget
/// keeps the previous sink. Files use mode `0600` where supported.
#[derive(Clone, Debug, Default)]
pub struct LogFile {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Debug)]
struct Inner {
    file: Option<File>,
    path: Option<PathBuf>,
    size: u64,
    pending_error: Option<String>,
    failed: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            file: None,
            path: None,
            size: 0,
            pending_error: None,
            failed: false,
        }
    }
}

impl LogFile {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a new log file path. Empty disables file logging.
    pub fn apply(&self, path: &str) -> io::Result<()> {
        let path = path.trim();
        let mut guard = self.inner.lock().unwrap();

        if path.is_empty() {
            return guard.close();
        }

        let resolved = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));

        if guard.path.as_ref() == Some(&resolved) && guard.file.is_some() {
            return Ok(());
        }

        match open_log_file(&resolved) {
            Ok((file, size)) => {
                let previous = guard.file.take();
                guard.file = Some(file);
                guard.path = Some(resolved);
                guard.size = size;
                guard.failed = false;
                guard.pending_error = None;
                drop(previous);
                Ok(())
            }
            Err(e) => {
                guard.record_error(&format!("open log file: {e}"));
                Err(e)
            }
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.inner.lock().unwrap().path.clone()
    }

    pub fn take_error(&self) -> Option<String> {
        self.inner.lock().unwrap().pending_error.take()
    }

    pub fn close(&self) -> io::Result<()> {
        let mut guard = self.inner.lock().unwrap();
        let previous = guard.file.take();
        guard.path = None;
        guard.size = 0;
        guard.failed = false;
        guard.pending_error = None;
        drop(previous);
        Ok(())
    }

    pub fn write(&self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }

        let mut guard = self.inner.lock().unwrap();

        if guard.path.is_none() {
            return Ok(data.len());
        }

        if guard.file.is_none() {
            let path = guard.path.as_ref().unwrap().clone();
            match open_log_file(&path) {
                Ok((file, size)) => {
                    guard.file = Some(file);
                    guard.size = size;
                }
                Err(e) => {
                    guard.record_error(&format!("open log file: {e}"));
                    return Err(e);
                }
            }
        }

        if guard.size > 0 && (guard.size >= LOG_FILE_LIMIT || (data.len() as u64) > LOG_FILE_LIMIT - guard.size) {
            if let Err(e) = guard.rotate_locked() {
                guard.record_error(&format!("rotate log file: {e}"));
                return Err(e);
            }
        }

        let file = guard.file.as_mut().unwrap();
        let written = file.write(data)?;
        guard.size += written as u64;
        if written != data.len() {
            guard.record_error(&format!("write log file: short write ({written}/{})", data.len()));
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
        }
        guard.failed = false;
        Ok(written)
    }
}

impl Inner {
    fn close(&mut self) -> io::Result<()> {
        let previous = self.file.take();
        self.path = None;
        self.size = 0;
        self.failed = false;
        self.pending_error = None;
        drop(previous);
        Ok(())
    }

    fn rotate_locked(&mut self) -> io::Result<()> {
        let current_path = self.path.as_ref().unwrap().clone();
        let current = fs::metadata(&current_path).map_err(|e| {
            io::Error::new(io::ErrorKind::Other, format!("inspect active log file: {e}"))
        })?;
        if !current.is_file() {
            return Err(io::Error::new(io::ErrorKind::Other, "active log file was replaced or is not a regular file"));
        }

        let backup = current_path.with_extension("log.1");
        if let Ok(info) = fs::symlink_metadata(&backup) {
            if info.file_type().is_symlink() || !info.file_type().is_file() {
                return Err(io::Error::new(io::ErrorKind::Other, "log backup is not a regular file"));
            }
        } else if let Err(e) = fs::symlink_metadata(&backup) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(io::Error::new(io::ErrorKind::Other, format!("inspect log backup: {e}")));
            }
        }

        let previous = self.file.take();
        drop(previous);
        self.file = None;
        let mut rotate_err: Option<io::Error> = None;
        if let Err(e) = fs::remove_file(&backup) {
            if e.kind() != io::ErrorKind::NotFound {
                rotate_err = Some(io::Error::new(io::ErrorKind::Other, format!("remove previous log backup: {e}")));
            }
        } else if let Err(e) = fs::rename(&current_path, &backup) {
            rotate_err = Some(io::Error::new(io::ErrorKind::Other, format!("rotate log file: {e}")));
        }

        match open_log_file(&current_path) {
            Ok((file, size)) => {
                self.file = Some(file);
                self.size = size;
            }
            Err(e) => {
                rotate_err = Some(io::Error::new(io::ErrorKind::Other, format!("reopen log file: {e}")));
            }
        }

        if let Some(e) = rotate_err {
            Err(e)
        } else {
            Ok(())
        }
    }

    fn record_error(&mut self, msg: &str) {
        if !self.failed && self.pending_error.is_none() {
            self.pending_error = Some(msg.to_string());
        }
        self.failed = true;
    }
}

fn open_log_file(path: &Path) -> io::Result<(File, u64)> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("create log directory: {e}"))
            })?;
        }
    }

    if let Ok(info) = fs::symlink_metadata(path) {
        if info.file_type().is_symlink() || !info.file_type().is_file() {
            return Err(io::Error::new(io::ErrorKind::Other, "log file is not a regular file"));
        }
    } else if let Err(e) = fs::symlink_metadata(path) {
        if e.kind() != io::ErrorKind::NotFound {
            return Err(io::Error::new(io::ErrorKind::Other, format!("inspect log file: {e}")));
        }
    }

    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(true)
        .open(path)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("open log file: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }

    let opened = file.metadata().map_err(|e| {
        io::Error::new(io::ErrorKind::Other, format!("inspect opened log file: {e}"))
    })?;
    if !opened.is_file() {
        return Err(io::Error::new(io::ErrorKind::Other, "opened log file is not a regular file"));
    }

    let size = opened.len();
    Ok((file, size))
}

/// `Arc<Mutex<LogFile>>` wrapper implementing `io::Write` for use as a
/// `tracing_subscriber` writer.
#[derive(Clone, Debug, Default)]
pub struct LogFileWriter {
    inner: Arc<Mutex<LogFile>>,
}

impl LogFileWriter {
    pub fn new(log_file: LogFile) -> Self {
        Self {
            inner: Arc::new(Mutex::new(log_file)),
        }
    }

    pub fn apply(&self, path: &str) -> io::Result<()> {
        self.inner.lock().unwrap().apply(path)
    }

    pub fn take_error(&self) -> Option<String> {
        self.inner.lock().unwrap().take_error()
    }
}

impl Write for LogFileWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.inner.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        // File writes are flushed by the OS page cache; nothing to do here.
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFileWriter {
    type Writer = Self;

    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}
