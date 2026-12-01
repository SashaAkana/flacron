#[cfg(not(target_os = "linux"))]
compile_error!("Flacron supports Linux only");

mod config;
mod executor;
mod logging;
mod scheduler;
mod state;

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

/// The inode must remain in place while any instance holds the advisory lock.
/// Never unlink a PID file to unlock a running process.
struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .with_context(|| format!("open lock {}", path.display()))?;
        if !file.metadata()?.is_file() {
            bail!("PID file must be regular");
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error())
                .context("cannot acquire instance lock (another daemon may be running)");
        }
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        writeln!(file, "{}", std::process::id())?;
        file.sync_data()?;
        Ok(Self { _file: file })
    }
}

fn status(path: &Path) -> Result<()> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            println!("stopped (no lock file)");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        bail!("PID file must be regular");
    }
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        println!("stopped (lock available)");
    } else {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::WouldBlock {
            return Err(e.into());
        }
        println!("running (lock held)");
    }
    Ok(())
}

fn help() {
    println!("Flacron {}\nUsage: flacron [run|validate|next|status|history] [config.yml]\n       flacron <config.yml>  # legacy run form\nAll schedules are UTC. 'next' shows next raw trigger per schedule (before filters).", env!("CARGO_PKG_VERSION"));
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mode, path) = match args.as_slice() {
        [] => ("run", "config.yml"),
        [a] if a == "--help" || a == "-h" => {
            help();
            return Ok(());
        }
        [a] if a == "--version" || a == "-V" => {
            println!("flacron {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        [a] if ["run", "validate", "next", "status", "history"].contains(&a.as_str()) => {
            (a.as_str(), "config.yml")
        }
        [a] if !a.starts_with('-') => ("run", a.as_str()),
        [a, b] if ["run", "validate", "next", "status", "history"].contains(&a.as_str()) => {
            (a.as_str(), b.as_str())
        }
        _ => bail!("invalid arguments; use --help"),
    };
    let cfg = config::load(path)?;
    match mode {
        "validate" => {
            println!("Configuration valid ({} jobs)", cfg.jobs.len());
            return Ok(());
        }
        "next" => {
            let now = Utc::now();
            for j in cfg.jobs.iter().filter(|j| j.enabled) {
                for (i, s) in j.schedules.iter().enumerate() {
                    match scheduler::compute_next(s, now, now) {
                        Some(at) => println!(
                            "{} #{}: {} (filters: {})",
                            j.name,
                            i + 1,
                            at.to_rfc3339(),
                            scheduler::allowed(s, at)
                        ),
                        None => println!("{} #{}: exhausted", j.name, i + 1),
                    }
                }
            }
            return Ok(());
        }
        "status" => return status(&cfg.pid_file),
        "history" => {
            for event in state::read_events(&cfg.state_file)? {
                println!("{}", serde_json::to_string(&event)?);
            }
            return Ok(());
        }
        _ => {}
    }
    let _lock = InstanceLock::acquire(&cfg.pid_file)?;
    // Register handlers before any recovery or job dispatch.
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handler = tokio::spawn(async move {
        tokio::select! { _ = sigterm.recv() => {}, _ = sigint.recv() => {} }
        log::info!("Shutdown requested");
        let _ = shutdown_tx.send(true);
    });
    logging::init(&cfg.log_dir)?;
    log::info!("Flacron {} starting", env!("CARGO_PKG_VERSION"));
    let state = Arc::new(state::StateManager::open(
        cfg.state_file,
        cfg.state_max_size,
        cfg.recovery_window_hours,
    )?);
    let executor = Arc::new(executor::Executor::new(
        cfg.log_dir,
        state,
        cfg.max_concurrent_jobs,
    ));
    let result = scheduler::run(executor, cfg.jobs, cfg.shutdown_timeout, shutdown_rx).await;
    handler.abort();
    log::info!("Flacron stopped");
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_survives_stale_pid_and_excludes_second_instance() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pid");
        std::fs::write(&path, "1\n").unwrap();
        let lock = InstanceLock::acquire(&path).unwrap();
        assert!(InstanceLock::acquire(&path).is_err());
        drop(lock);
        assert!(path.exists());
        assert!(InstanceLock::acquire(&path).is_ok());
    }
    #[test]
    fn pid_symlinks_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let link = temp.path().join("link");
        std::fs::write(&target, "untouched").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(InstanceLock::acquire(&link).is_err());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "untouched");
    }
}
