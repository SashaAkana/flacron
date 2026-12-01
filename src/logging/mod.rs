use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

struct DualWriter(File);

impl Write for DualWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Keep stderr useful even when disk space is exhausted.
        io::stderr().write_all(buf)?;
        self.0.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub fn init(log_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(log_dir)?;
    let path = log_dir.join("flacron.log");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "daemon log must be a regular file"
    );
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Info)
        .parse_default_env()
        .target(env_logger::Target::Pipe(Box::new(DualWriter(file))))
        .format_timestamp_millis()
        .try_init()?;
    Ok(())
}

pub fn job_log_path(log_dir: &Path, job_name: &str, override_path: Option<&Path>) -> PathBuf {
    override_path
        .map(Path::to_owned)
        .unwrap_or_else(|| log_dir.join(format!("{job_name}.log")))
}

pub fn maybe_rotate_job_log(path: &Path, max_size: u64) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(meta.is_file(), "job log must be a regular file");
            if meta.len() >= max_size {
                let mut old = path.as_os_str().to_os_string();
                old.push(".old");
                std::fs::rename(path, PathBuf::from(old))?;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
