//! Tracing subscriber writing to stderr/journal and a bounded hub.log file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
const LOG_FILE_NAME: &str = "hub.log";

#[derive(Clone)]
pub struct LogWriter {
    sink: Arc<Mutex<Option<LogFile>>>,
}

struct LogFile {
    path: PathBuf,
    file: File,
    size: u64,
}

impl LogFile {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = open_private_log_file(&path)?;
        let size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        Ok(Self { path, file, size })
    }

    fn write_bytes(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.size.saturating_add(buf.len() as u64) > MAX_LOG_BYTES {
            self.rotate()?;
        }
        self.file.write_all(buf)?;
        self.size = self.size.saturating_add(buf.len() as u64);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        let _ = self.file.flush();
        let rotated = rotated_path(&self.path);
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(&self.path, &rotated);
        self.file = open_private_log_file(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

fn open_private_log_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(path)?;
    restrict_log_permissions(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn restrict_log_permissions(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = file.metadata()?.permissions();
    permissions.set_mode(0o600);
    file.set_permissions(permissions)
}

#[cfg(not(unix))]
fn restrict_log_permissions(_file: &File) -> io::Result<()> {
    Ok(())
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_owned();
    os.push(".1");
    PathBuf::from(os)
}

impl LogWriter {
    /// Opens `<log_dir>/hub.log` (if possible) and writes a stderr-only writer otherwise.
    pub fn new(log_dir: &Path) -> Self {
        let sink = open_log_sink(log_dir);
        Self {
            sink: Arc::new(Mutex::new(sink)),
        }
    }
}

fn open_log_sink(log_dir: &Path) -> Option<LogFile> {
    if let Err(error) = fs::create_dir_all(log_dir) {
        let _ = writeln!(
            io::stderr(),
            "camera-hub: cannot create log directory {}: {error}",
            log_dir.display()
        );
        return None;
    }
    match LogFile::open(log_dir.join(LOG_FILE_NAME)) {
        Ok(log) => Some(log),
        Err(error) => {
            let _ = writeln!(io::stderr(), "camera-hub: cannot open hub.log: {error}");
            None
        }
    }
}

impl<'a> MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Ok(mut guard) = self.sink.lock()
            && let Some(log) = guard.as_mut()
            && let Err(error) = log.write_bytes(buf)
        {
            let _ = writeln!(io::stderr(), "camera-hub: hub.log write failed: {error}");
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Ok(mut guard) = self.sink.lock()
            && let Some(log) = guard.as_mut()
        {
            let _ = log.file.flush();
        }
        Ok(())
    }
}

/// Initializes the global tracing subscriber (stderr + hub.log).
pub fn init(log_dir: &Path) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let writer = LogWriter::new(log_dir);
    let result = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .with_target(false)
        .try_init();
    if result.is_err() {
        let _ = writeln!(
            io::stderr(),
            "camera-hub: tracing subscriber already initialized"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn test_log_dir() -> PathBuf {
        std::env::temp_dir().join(format!(
            "camera-hub-log-test-{}-{}",
            std::process::id(),
            TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o777)
            .unwrap_or(0)
    }

    #[test]
    fn log_files_are_owner_only_across_rotation() {
        let dir = test_log_dir();
        fs::create_dir_all(&dir).expect("create log dir");
        let path = dir.join(LOG_FILE_NAME);
        let mut log = LogFile::open(path.clone()).expect("open log");
        assert_eq!(mode_of(&path), 0o600, "fresh hub.log mode");
        log.write_bytes(b"first line\n").expect("write");
        log.size = MAX_LOG_BYTES;
        log.write_bytes(b"next line\n").expect("write rotated");
        assert_eq!(mode_of(&path), 0o600, "active hub.log mode");
        assert_eq!(
            mode_of(&rotated_path(&path)),
            0o600,
            "rotated hub.log.1 mode"
        );
        drop(log);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_existing_world_readable_log_tightens_mode() {
        let dir = test_log_dir();
        fs::create_dir_all(&dir).expect("create log dir");
        let path = dir.join(LOG_FILE_NAME);
        fs::write(&path, b"legacy\n").expect("write legacy log");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod legacy");
        let log = LogFile::open(path.clone()).expect("open existing log");
        assert_eq!(mode_of(&path), 0o600, "existing hub.log mode");
        drop(log);
        let _ = fs::remove_dir_all(&dir);
    }
}
