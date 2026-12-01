use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::scheduler::CronSpec;

const MAX_DURATION: u64 = 366 * 24 * 3600;

pub fn parse_duration_secs(s: &str) -> Result<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !c.is_ascii_digit())
        .context("missing duration unit")?;
    let n: u64 = s[..split].parse().context("invalid duration number")?;
    let scale = match &s[split..] {
        "s" | ".second" | ".seconds" => 1,
        "m" | ".minute" | ".minutes" => 60,
        "h" | ".hour" | ".hours" => 3600,
        "d" | ".day" | ".days" => 86400,
        "w" | ".week" | ".weeks" => 604800,
        _ => bail!("invalid duration unit: {s}"),
    };
    let secs = n.checked_mul(scale).context("duration overflow")?;
    if !(1..=MAX_DURATION).contains(&secs) {
        bail!("duration must be between 1 second and 366 days: {s}");
    }
    Ok(secs)
}

pub fn parse_time_of_day(s: &str) -> Result<(u32, u32)> {
    let s = s.trim().to_ascii_lowercase();
    match s.as_str() {
        "midnight" => return Ok((0, 0)),
        "noon" => return Ok((12, 0)),
        _ => {}
    }
    let (clock, meridiem) = if let Some(t) = s.strip_suffix(" am") {
        (t.trim(), Some(false))
    } else if let Some(t) = s.strip_suffix(" pm") {
        (t.trim(), Some(true))
    } else {
        (s.as_str(), None)
    };
    let (h, m) = clock.split_once(':').context("expected HH:MM")?;
    let mut hour: u32 = h.parse().context("invalid hour")?;
    let minute: u32 = m.parse().context("invalid minute")?;
    if let Some(pm) = meridiem {
        if !(1..=12).contains(&hour) {
            bail!("12-hour clock requires hour 1–12");
        }
        hour = hour % 12 + if pm { 12 } else { 0 };
    }
    if hour > 23 || minute > 59 {
        bail!("time out of range: {s}");
    }
    Ok((hour, minute))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    log_dir: PathBuf,
    state_file: PathBuf,
    pid_file: PathBuf,
    #[serde(default = "default_state_size")]
    state_max_size: u64,
    #[serde(default = "default_recovery")]
    recovery_window_hours: u64,
    #[serde(default = "default_shutdown")]
    shutdown_timeout: u64,
    #[serde(default = "default_concurrency")]
    max_concurrent_jobs: usize,
    jobs: Vec<RawJob>,
}
fn default_state_size() -> u64 {
    104_857_600
}
fn default_recovery() -> u64 {
    1
}
fn default_shutdown() -> u64 {
    30
}
fn default_concurrency() -> usize {
    32
}
fn default_enabled() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJob {
    name: String,
    description: Option<String>,
    command: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
    timeout: Option<String>,
    working_dir: Option<PathBuf>,
    run_as: Option<String>,
    #[serde(default)]
    prevent_overlap: bool,
    #[serde(default)]
    environment: HashMap<String, String>,
    log_file: Option<PathBuf>,
    log_max_size: Option<u64>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    max_retries: u32,
    retry_delay: Option<String>,
    every: Option<String>,
    at: Option<String>,
    cron: Option<String>,
    weekdays: Option<Vec<u8>>,
    between: Option<Vec<String>>,
    schedules: Option<Vec<RawSchedule>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSchedule {
    every: Option<String>,
    at: Option<String>,
    cron: Option<String>,
    weekdays: Option<Vec<u8>>,
    between: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub log_dir: PathBuf,
    pub state_file: PathBuf,
    pub pid_file: PathBuf,
    pub state_max_size: u64,
    pub recovery_window_hours: u64,
    pub shutdown_timeout: u64,
    pub max_concurrent_jobs: usize,
    pub jobs: Vec<JobConfig>,
}

#[derive(Debug, Clone)]
pub struct JobConfig {
    pub name: String,
    pub description: Option<String>,
    pub command: String,
    pub enabled: bool,
    pub timeout_secs: Option<u64>,
    pub working_dir: Option<PathBuf>,
    pub run_as: Option<String>,
    pub prevent_overlap: bool,
    pub environment: HashMap<String, String>,
    pub log_file: Option<PathBuf>,
    pub log_max_size: Option<u64>,
    pub depends_on: Vec<String>,
    pub max_retries: u32,
    pub retry_delay_secs: Option<u64>,
    pub schedules: Vec<ScheduleConfig>,
}

#[derive(Debug, Clone)]
pub struct ScheduleConfig {
    pub kind: ScheduleKind,
    pub weekdays: Vec<u8>,
    pub between: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub enum ScheduleKind {
    Interval {
        secs: u64,
        at_hm: Option<(u32, u32)>,
    },
    Daily {
        hour: u32,
        minute: u32,
    },
    Cron(Box<CronSpec>),
}

pub fn load(path: &str) -> Result<Config> {
    let content = std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
    parse(&content)
}

pub fn parse(content: &str) -> Result<Config> {
    let raw: RawConfig = serde_yaml::from_str(content).context("invalid YAML configuration")?;
    if raw.state_max_size == 0
        || raw.shutdown_timeout > 3600
        || raw.recovery_window_hours > 8784
        || !(1..=1024).contains(&raw.max_concurrent_jobs)
    {
        bail!("invalid state_max_size, shutdown_timeout (0–3600), recovery_window_hours (0–8784) or max_concurrent_jobs (1–1024)");
    }
    for path in [&raw.log_dir, &raw.state_file, &raw.pid_file] {
        if path.as_os_str().is_empty() {
            bail!("empty path");
        }
    }
    if raw.state_file == raw.pid_file {
        bail!("state_file and pid_file must differ");
    }
    let mut names = HashSet::new();
    let mut jobs = Vec::new();
    for job in raw.jobs {
        if job.name.is_empty()
            || job.name.len() > 128
            || !job
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || job.name == "flacron"
        {
            bail!("invalid or reserved job name: {}", job.name);
        }
        if !names.insert(job.name.clone()) {
            bail!("duplicate job: {}", job.name);
        }
        let name = job.name.clone();
        jobs.push(convert_job(job).with_context(|| format!("job {name}"))?);
    }
    validate_dependencies(&jobs)?;
    // Reject obvious path collisions; administrators must also avoid filesystem aliases.
    let mut files = HashSet::new();
    let rotated = |path: &std::path::Path| {
        let mut name = path.as_os_str().to_os_string();
        name.push(".old");
        PathBuf::from(name)
    };
    for path in [
        raw.state_file.clone(),
        rotated(&raw.state_file),
        raw.pid_file.clone(),
        raw.log_dir.join("flacron.log"),
    ] {
        if !files.insert(path) {
            bail!("state, PID, daemon log and rotation paths must differ");
        }
    }
    for j in &jobs {
        let path = crate::logging::job_log_path(&raw.log_dir, &j.name, j.log_file.as_deref());
        if j.log_max_size.is_some() && !files.insert(rotated(&path)) {
            bail!(
                "{}: rotated log path collides with another runtime file",
                j.name
            );
        }
        if !files.insert(path) {
            bail!("{}: log path collides with another runtime file", j.name);
        }
    }
    Ok(Config {
        log_dir: raw.log_dir,
        state_file: raw.state_file,
        pid_file: raw.pid_file,
        state_max_size: raw.state_max_size,
        recovery_window_hours: raw.recovery_window_hours,
        shutdown_timeout: raw.shutdown_timeout,
        max_concurrent_jobs: raw.max_concurrent_jobs,
        jobs,
    })
}

fn convert_job(raw: RawJob) -> Result<JobConfig> {
    if raw.command.trim().is_empty() || raw.command.contains('\0') {
        bail!("invalid command");
    }
    if raw.max_retries > 100 || raw.log_max_size == Some(0) {
        bail!("max_retries must be <= 100 and log_max_size must be positive");
    }
    if raw.log_max_size.is_some() && !raw.prevent_overlap {
        bail!("log_max_size requires prevent_overlap: true");
    }
    if let Some(user) = &raw.run_as {
        crate::executor::validate_user(user)?;
    }
    let top = raw.every.is_some()
        || raw.at.is_some()
        || raw.cron.is_some()
        || raw.weekdays.is_some()
        || raw.between.is_some();
    let schedules = match raw.schedules {
        Some(list) if !top => list,
        Some(_) => bail!("do not mix schedules with top-level schedule fields"),
        None => vec![RawSchedule {
            every: raw.every,
            at: raw.at,
            cron: raw.cron,
            weekdays: raw.weekdays,
            between: raw.between,
        }],
    };
    if schedules.is_empty() {
        bail!("at least one schedule required");
    }
    let schedules = schedules
        .into_iter()
        .map(convert_schedule)
        .collect::<Result<Vec<_>>>()?;
    Ok(JobConfig {
        name: raw.name,
        description: raw.description,
        command: raw.command,
        enabled: raw.enabled,
        timeout_secs: raw
            .timeout
            .as_deref()
            .map(parse_duration_secs)
            .transpose()?,
        working_dir: raw.working_dir,
        run_as: raw.run_as,
        prevent_overlap: raw.prevent_overlap,
        environment: raw.environment,
        log_file: raw.log_file,
        log_max_size: raw.log_max_size,
        depends_on: raw.depends_on,
        max_retries: raw.max_retries,
        retry_delay_secs: raw
            .retry_delay
            .as_deref()
            .map(parse_duration_secs)
            .transpose()?,
        schedules,
    })
}

fn convert_schedule(raw: RawSchedule) -> Result<ScheduleConfig> {
    let weekdays = raw.weekdays.unwrap_or_default();
    if weekdays.iter().any(|&d| d > 6) {
        bail!("weekdays must be 0–6");
    }
    let between = if let Some(window) = raw.between {
        if window.len() != 2 {
            bail!("between requires two times");
        }
        let (h, m) = parse_time_of_day(&window[0])?;
        let start = h * 3600 + m * 60;
        let (h, m) = parse_time_of_day(&window[1])?;
        let end = h * 3600 + m * 60;
        if start == end {
            bail!("empty between window");
        }
        Some((start, end))
    } else {
        None
    };
    let at = raw.at.as_deref().map(parse_time_of_day).transpose()?;
    let kind = match (raw.cron, raw.every, at) {
        (Some(expr), None, None) => ScheduleKind::Cron(Box::new(CronSpec::parse(&expr)?)),
        (None, Some(every), at_hm) => ScheduleKind::Interval {
            secs: parse_duration_secs(&every)?,
            at_hm,
        },
        (None, None, Some((hour, minute))) => ScheduleKind::Daily { hour, minute },
        _ => bail!("choose cron, every (optionally at), or at"),
    };
    Ok(ScheduleConfig {
        kind,
        weekdays,
        between,
    })
}

fn validate_dependencies(jobs: &[JobConfig]) -> Result<()> {
    let by_name: HashMap<&str, &JobConfig> = jobs.iter().map(|j| (j.name.as_str(), j)).collect();
    // Kahn's algorithm avoids recursion on large dependency graphs.
    let mut remaining: HashMap<&str, usize> = HashMap::new();
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for j in jobs {
        let mut unique = HashSet::new();
        for dep in &j.depends_on {
            let target = by_name
                .get(dep.as_str())
                .with_context(|| format!("{}: unknown dependency {dep}", j.name))?;
            if !unique.insert(dep) {
                bail!("{}: duplicate dependency {dep}", j.name);
            }
            if j.enabled && !target.enabled {
                bail!("{}: dependency {dep} is disabled", j.name);
            }
            reverse
                .entry(dep.as_str())
                .or_default()
                .push(j.name.as_str());
        }
        remaining.insert(j.name.as_str(), j.depends_on.len());
    }
    let mut ready: Vec<&str> = remaining
        .iter()
        .filter_map(|(&name, &n)| (n == 0).then_some(name))
        .collect();
    let mut visited = 0;
    while let Some(name) = ready.pop() {
        visited += 1;
        for &dependent in reverse.get(name).into_iter().flatten() {
            let n = remaining.get_mut(dependent).expect("validated dependency");
            *n -= 1;
            if *n == 0 {
                ready.push(dependent);
            }
        }
    }
    if visited != jobs.len() {
        bail!("dependency cycle");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: &str = "log_dir: logs\nstate_file: state.jsonl\npid_file: flacron.pid\njobs:\n";
    #[test]
    fn durations() {
        for (s, n) in [
            ("5.minutes", 300),
            ("1.hour", 3600),
            ("2d", 172800),
            ("1w", 604800),
        ] {
            assert_eq!(parse_duration_secs(s).unwrap(), n);
        }
        for s in [
            "0s",
            "-1s",
            "1.5h",
            "1year",
            "18446744073709551615h",
            "367d",
        ] {
            assert!(parse_duration_secs(s).is_err(), "{s}");
        }
    }
    #[test]
    fn clocks() {
        for (s, expected) in [
            ("12:30", (12, 30)),
            ("12:00 am", (0, 0)),
            ("12:00 pm", (12, 0)),
            ("3:30 pm", (15, 30)),
            ("noon", (12, 0)),
            ("midnight", (0, 0)),
        ] {
            assert_eq!(parse_time_of_day(s).unwrap(), expected);
        }
        for s in ["0:00 am", "13:00 am", "24:00", "23:60", "12"] {
            assert!(parse_time_of_day(s).is_err());
        }
    }
    #[test]
    fn rejects_bad_config() {
        for job in [
            "name: ../bad, command: true, every: 1s",
            "name: x, command: 'true', every: 0s",
            "name: x, command: 'true', cron: '* * * * *', at: noon",
            "name: x, command: 'true', every: 1s, typo: true",
            "name: x, command: 'true', every: 1s, between: ['12:00','12:00']",
            "name: x, command: 'true', every: 1s, depends_on: [x]",
        ] {
            assert!(parse(&format!("{BASE}- {{{job}}}\n")).is_err(), "{job}");
        }
    }
    #[test]
    fn validates_graph() {
        let a = "- {name: a, command: 'true', every: 1s, depends_on: [b]}\n";
        let b = "- {name: b, command: 'true', every: 1s}\n";
        assert!(parse(&format!("{BASE}{a}{b}")).is_ok());
        assert!(parse(&format!("{BASE}{a}")).is_err());
        assert!(parse(&format!(
            "{BASE}{a}- {{name: b, command: 'true', every: 1s, depends_on: [a]}}\n"
        ))
        .is_err());
        assert!(parse(&format!(
            "{BASE}{a}- {{name: b, command: 'true', every: 1s, enabled: false}}\n"
        ))
        .is_err());
    }
}
