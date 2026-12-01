use std::collections::HashMap;
use std::ffi::CString;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::config::JobConfig;
use crate::logging;
use crate::state::{EventKind, StateEvent, StateManager};

#[derive(Default)]
struct Registry {
    active: HashMap<String, usize>,
    last_success: HashMap<String, bool>,
    total: usize,
}

#[derive(Default, Clone)]
struct RunningGuard(Arc<Mutex<Registry>>);

struct Reservation {
    guard: RunningGuard,
    name: String,
    success: bool,
}

impl RunningGuard {
    fn reserve(
        &self,
        job: &JobConfig,
        limit: usize,
    ) -> std::result::Result<Reservation, &'static str> {
        let mut r = self.0.lock().expect("registry mutex");
        if job.prevent_overlap && r.active.contains_key(&job.name) {
            return Err("overlap");
        }
        if r.total >= limit {
            return Err("concurrency limit");
        }
        if job
            .depends_on
            .iter()
            .any(|dep| r.active.contains_key(dep) || r.last_success.get(dep) != Some(&true))
        {
            return Err("dependency not ready");
        }
        *r.active.entry(job.name.clone()).or_default() += 1;
        r.total += 1;
        Ok(Reservation {
            guard: self.clone(),
            name: job.name.clone(),
            success: false,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut r = self.guard.0.lock().expect("registry mutex");
        let n = r.active.get_mut(&self.name).expect("reserved job");
        *n -= 1;
        if *n == 0 {
            r.active.remove(&self.name);
        }
        r.total -= 1;
        r.last_success.insert(self.name.clone(), self.success);
    }
}

pub struct Executor {
    log_dir: PathBuf,
    state: Arc<StateManager>,
    guard: RunningGuard,
    max_concurrent: usize,
}

impl Executor {
    pub fn new(log_dir: PathBuf, state: Arc<StateManager>, max_concurrent: usize) -> Self {
        Self {
            log_dir,
            state,
            guard: RunningGuard::default(),
            max_concurrent,
        }
    }

    pub fn dispatch(
        self: &Arc<Self>,
        tasks: &mut JoinSet<()>,
        job: JobConfig,
        shutdown: watch::Receiver<bool>,
        force: watch::Receiver<bool>,
    ) {
        let id = Uuid::new_v4().to_string();
        let reservation = match self.guard.reserve(&job, self.max_concurrent) {
            Ok(r) => r,
            Err(reason) => {
                // Avoid unbounded tasks during saturation: skips are logged, not queued.
                log::warn!("Job '{}' skipped: {reason}", job.name);
                return;
            }
        };
        let executor = self.clone();
        tasks.spawn(async move {
            let mut reservation = reservation;
            match executor.run_job(&job, &id, shutdown, force).await {
                Ok(success) => reservation.success = success,
                Err(e) => log::error!("Job '{}' internal error: {e:#}", job.name),
            }
        });
    }

    async fn record(&self, event: StateEvent) -> Result<()> {
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || state.append(event))
            .await
            .context("journal worker failed")??;
        Ok(())
    }

    async fn run_job(
        &self,
        job: &JobConfig,
        id: &str,
        mut shutdown: watch::Receiver<bool>,
        mut force: watch::Receiver<bool>,
    ) -> Result<bool> {
        log::debug!("Dispatch {} ({:?}) run {id}", job.name, job.description);
        for attempt in 0..=job.max_retries {
            if *shutdown.borrow() || *force.borrow() {
                return Ok(false);
            }
            let outcome = self.run_attempt(job, id, attempt, &mut force).await?;
            if outcome == EventKind::Finished {
                return Ok(true);
            }
            if outcome == EventKind::Cancelled || *shutdown.borrow() || attempt == job.max_retries {
                return Ok(false);
            }
            let delay = Duration::from_secs(job.retry_delay_secs.unwrap_or(0));
            tokio::select! {
                biased;
                _ = cancelled(&mut shutdown) => return Ok(false),
                _ = tokio::time::sleep(delay) => {}
            }
        }
        Ok(false)
    }

    async fn run_attempt(
        &self,
        job: &JobConfig,
        id: &str,
        attempt: u32,
        force: &mut watch::Receiver<bool>,
    ) -> Result<EventKind> {
        let path = logging::job_log_path(&self.log_dir, &job.name, job.log_file.as_deref());
        let job_copy = job.clone();
        let cmd = tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            // Rotation while another invocation has the log open can lose its output.
            // Only rotate for jobs that guarantee non-overlap; other jobs use external logrotate.
            if job_copy.prevent_overlap {
                if let Some(max) = job_copy.log_max_size {
                    logging::maybe_rotate_job_log(&path, max)?;
                }
            }
            build_command(&job_copy, &path)
        })
        .await
        .context("command preparation worker failed")?;
        let mut ev = StateEvent::new(&job.name, id, attempt, EventKind::Started);
        // Persist intent before spawning. A crash between fork and the PID update
        // still leaves an orphan record, even if its PID is unknown.
        self.record(ev.clone()).await?;
        let start = Instant::now();
        let mut child = match cmd.and_then(|mut cmd| {
            if *force.borrow() {
                bail!("shutdown requested");
            }
            Ok(cmd.spawn()?)
        }) {
            Ok(child) => child,
            Err(e) => {
                ev.event = if *force.borrow() {
                    EventKind::Cancelled
                } else {
                    EventKind::Failed
                };
                ev.timestamp = chrono::Utc::now();
                ev.error = Some(format!("cannot prepare/spawn command: {e:#}"));
                self.record(ev.clone()).await?;
                return Ok(ev.event);
            }
        };
        let pid = child.id().context("missing child PID")?;
        ev.pid = Some(pid);
        ev.event = EventKind::Spawned;
        if let Err(e) = self.record(ev.clone()).await {
            terminate_group(&mut child, pid).await?;
            return Err(e);
        }
        log::info!(
            "Job '{}' started (run={id}, attempt={attempt}, pid={pid})",
            job.name
        );
        let timeout = async {
            match job.timeout_secs {
                Some(secs) => {
                    tokio::time::sleep(Duration::from_secs(secs).saturating_sub(start.elapsed()))
                        .await
                }
                None => std::future::pending::<()>().await,
            }
        };
        enum End {
            Wait(io::Result<std::process::ExitStatus>),
            Timeout,
            Cancelled,
        }
        let end = tokio::select! {
            biased;
            _ = cancelled(force) => End::Cancelled,
            result = child.wait() => End::Wait(result),
            _ = timeout => End::Timeout,
        };
        ev.timestamp = chrono::Utc::now();
        match end {
            End::Wait(Ok(status)) => {
                ev.exit_code = status.code();
                ev.event = if status.success() {
                    EventKind::Finished
                } else {
                    EventKind::Failed
                };
                if !status.success() {
                    ev.error = Some(status.to_string());
                }
            }
            End::Wait(Err(e)) => {
                ev.event = EventKind::Failed;
                ev.error = Some(format!("wait failed: {e}"));
                terminate_group(&mut child, pid).await?;
            }
            End::Timeout | End::Cancelled => {
                ev.event = if matches!(end, End::Timeout) {
                    EventKind::Timeout
                } else {
                    EventKind::Cancelled
                };
                ev.error = Some("process group killed".to_owned());
                terminate_group(&mut child, pid).await?;
            }
        }
        ev.duration_ms = Some(start.elapsed().as_millis() as u64);
        log::info!(
            "Job '{}' {:?} (run={id}, attempt={attempt})",
            job.name,
            ev.event
        );
        self.record(ev.clone()).await?;
        Ok(ev.event)
    }
}

async fn cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn terminate_group(child: &mut Child, pid: u32) -> Result<()> {
    // The leader has not been reaped on timeout/cancellation. Its PID cannot
    // be recycled until wait() completes; never signal a PID from the journal.
    let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if result != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(e).context("cannot kill process group");
        }
    }
    child.wait().await.context("reap terminated child")?;
    Ok(())
}

#[derive(Debug)]
pub struct User {
    uid: u32,
    gid: u32,
    home: std::ffi::OsString,
}

fn resolve_user(name: &str) -> Result<User> {
    use std::os::unix::ffi::OsStringExt;
    let name = CString::new(name)?;
    let mut buffer = vec![0u8; 16384];
    loop {
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result = std::ptr::null_mut();
        let code = unsafe {
            libc::getpwnam_r(
                name.as_ptr(),
                &mut pw,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };
        if code == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code)).context("getpwnam_r");
        }
        if result.is_null() {
            bail!("user {:?} not found", name);
        }
        if pw.pw_dir.is_null() {
            bail!("user has no home directory field");
        }
        let home = unsafe { std::ffi::CStr::from_ptr(pw.pw_dir) }
            .to_bytes()
            .to_vec();
        return Ok(User {
            uid: pw.pw_uid,
            gid: pw.pw_gid,
            home: std::ffi::OsString::from_vec(home),
        });
    }
}

pub fn validate_user(name: &str) -> Result<()> {
    if resolve_user(name)?.uid == 0 {
        bail!("run_as must name a non-root account");
    }
    Ok(())
}

fn build_command(job: &JobConfig, log_path: &Path) -> Result<Command> {
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(log_path)
        .with_context(|| format!("open job log {}", log_path.display()))?;
    if !log_file.metadata()?.is_file() {
        bail!("job log must be a regular file");
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(&job.command)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file.try_clone()?))
        .stderr(Stdio::from(log_file));
    cmd.kill_on_drop(true);
    // Place each invocation in its own process group before exec.
    cmd.process_group(0);
    if let Some(user) = &job.run_as {
        let user_info = resolve_user(user)?;
        if unsafe { libc::geteuid() } != 0 {
            bail!("run_as requires a root daemon");
        }
        if user_info.uid == 0 {
            bail!("run_as must name a non-root account");
        }
        cmd.env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &user_info.home)
            .env("USER", user)
            .env("LOGNAME", user);
        cmd.current_dir(&user_info.home);
        let (uid, gid) = (user_info.uid, user_info.gid);
        // Only async-signal-safe syscalls are allowed between fork and exec.
        // Fail closed on every credential operation and prevent setuid exec escalation.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(gid) != 0
                    || libc::setuid(uid) != 0
                    || libc::prctl(
                        libc::PR_SET_NO_NEW_PRIVS,
                        1 as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                    ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    if let Some(wd) = &job.working_dir {
        cmd.current_dir(wd);
    }
    cmd.envs(&job.environment);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(name: &str, overlap: bool, deps: Vec<String>) -> JobConfig {
        JobConfig {
            name: name.into(),
            description: None,
            command: "true".into(),
            enabled: true,
            timeout_secs: None,
            working_dir: None,
            run_as: None,
            prevent_overlap: overlap,
            environment: HashMap::new(),
            log_file: None,
            log_max_size: None,
            depends_on: deps,
            max_retries: 0,
            retry_delay_secs: None,
            schedules: vec![],
        }
    }
    #[test]
    fn reservations_are_atomic_and_released_on_drop() {
        let guard = RunningGuard::default();
        let j = job("a", true, vec![]);
        let first = guard.reserve(&j, 2).unwrap();
        assert!(guard.reserve(&j, 2).is_err());
        drop(first);
        assert!(guard.reserve(&j, 2).is_ok());
    }
    #[test]
    fn overlap_counts_all_instances_and_limits_capacity() {
        let guard = RunningGuard::default();
        let j = job("a", false, vec![]);
        let a = guard.reserve(&j, 2).unwrap();
        let b = guard.reserve(&j, 2).unwrap();
        assert!(guard.reserve(&j, 2).is_err());
        drop(a);
        assert!(guard.reserve(&job("a", true, vec![]), 2).is_err());
        drop(b);
        assert!(guard.reserve(&job("a", true, vec![]), 2).is_ok());
    }
    #[test]
    fn dependencies_require_completed_success_and_no_active_invocations() {
        let guard = RunningGuard::default();
        let a = job("a", false, vec![]);
        let b = job("b", true, vec!["a".into()]);
        assert!(guard.reserve(&b, 3).is_err());
        let mut reservation = guard.reserve(&a, 3).unwrap();
        reservation.success = true;
        assert!(guard.reserve(&b, 3).is_err());
        drop(reservation);
        assert!(guard.reserve(&b, 3).is_ok());
        drop(guard.reserve(&a, 3).unwrap());
        assert!(guard.reserve(&b, 3).is_err());
    }
}
