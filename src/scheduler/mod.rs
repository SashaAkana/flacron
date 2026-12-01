use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike, TimeDelta, Timelike, Utc};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::config::{JobConfig, ScheduleConfig, ScheduleKind};
use crate::executor::Executor;

/// Five-field Unix cron uses Sunday=0/7 and OR semantics for restricted DOM/DOW.
/// Six/seven-field expressions retain the cron crate's native semantics.
#[derive(Debug, Clone)]
pub struct CronSpec(Vec<cron::Schedule>);

impl CronSpec {
    pub fn parse(expr: &str) -> Result<Self> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        let expressions = match fields.as_slice() {
            [min, hour, dom, month, dow] => {
                let dow_native = normalize_dow(dow)?;
                if !dom.starts_with('*') && !dow.starts_with('*') {
                    vec![
                        format!("0 {min} {hour} {dom} {month} *"),
                        format!("0 {min} {hour} * {month} {dow_native}"),
                    ]
                } else {
                    vec![format!("0 {min} {hour} {dom} {month} {dow_native}")]
                }
            }
            [_, _, _, _, _, _] | [_, _, _, _, _, _, _] => vec![expr.to_owned()],
            _ => bail!("cron requires 5, 6 or 7 fields"),
        };
        let schedules = expressions
            .iter()
            .map(|e| {
                e.parse::<cron::Schedule>()
                    .with_context(|| format!("invalid cron: {expr}"))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self(schedules))
    }

    fn next(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.0.iter().filter_map(|s| s.after(&after).next()).min()
    }
}

fn normalize_dow(field: &str) -> Result<String> {
    // Expand numeric/name lists, ranges and steps in the Unix 0–7 domain.
    fn day(s: &str) -> Result<u32> {
        let n = match s.to_ascii_lowercase().as_str() {
            "sun" | "sunday" => 0,
            "mon" | "monday" => 1,
            "tue" | "tuesday" => 2,
            "wed" | "wednesday" => 3,
            "thu" | "thursday" => 4,
            "fri" | "friday" => 5,
            "sat" | "saturday" => 6,
            _ => s.parse::<u32>().context("invalid cron weekday")?,
        };
        if n > 7 {
            bail!("cron weekday must be 0–7");
        }
        Ok(n)
    }
    let mut days = [false; 7];
    for item in field.split(',') {
        let (part, step) = match item.split_once('/') {
            Some((p, s)) => (p, s.parse::<usize>().context("invalid cron step")?),
            None => (item, 1),
        };
        if step == 0 {
            bail!("cron step must be positive");
        }
        let (start, end) = if part == "*" {
            (0, 6)
        } else if let Some((a, b)) = part.split_once('-') {
            (day(a)?, day(b)?)
        } else {
            let d = day(part)?;
            (d, if item.contains('/') { 7 } else { d })
        };
        if start > end {
            bail!("descending weekday range");
        }
        for d in (start..=end).step_by(step) {
            days[(d % 7) as usize] = true;
        }
    }
    if days.iter().all(|&d| d) {
        return Ok("*".to_owned());
    }
    Ok(days
        .iter()
        .enumerate()
        .filter(|(_, d)| **d)
        .map(|(i, _)| (i + 1).to_string())
        .collect::<Vec<_>>()
        .join(","))
}

pub fn allowed(sched: &ScheduleConfig, at: DateTime<Utc>) -> bool {
    let weekday = at.weekday().num_days_from_sunday() as u8;
    if !sched.weekdays.is_empty() && !sched.weekdays.contains(&weekday) {
        return false;
    }
    let secs = at.num_seconds_from_midnight();
    match sched.between {
        Some((a, b)) if a < b => a <= secs && secs < b,
        Some((a, b)) => secs >= a || secs < b,
        None => true,
    }
}

/// Strictly after `after`. `origin` is fixed for the lifetime of an unanchored
/// interval; anchored intervals use 1970-01-01 HH:MM UTC, avoiding drift.
pub fn compute_next(
    sched: &ScheduleConfig,
    origin: DateTime<Utc>,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    match &sched.kind {
        ScheduleKind::Interval { secs, at_hm } => {
            let anchor = match at_hm {
                Some((h, m)) => DateTime::from_timestamp(i64::from(h * 3600 + m * 60), 0)?,
                None => origin,
            };
            let period = *secs as i64;
            let delta = after.signed_duration_since(anchor).num_seconds();
            let k = delta.div_euclid(period);
            let mut next = anchor.checked_add_signed(TimeDelta::seconds(k.checked_mul(period)?))?;
            if next <= after {
                next = next.checked_add_signed(TimeDelta::seconds(period))?;
            }
            Some(next)
        }
        ScheduleKind::Daily { hour, minute } => {
            let today = after.date_naive().and_hms_opt(*hour, *minute, 0)?.and_utc();
            if today > after {
                Some(today)
            } else {
                today.checked_add_signed(TimeDelta::days(1))
            }
        }
        ScheduleKind::Cron(spec) => spec.next(after),
    }
}

struct ScheduledJob {
    config: JobConfig,
    next: Vec<Option<DateTime<Utc>>>,
}

pub async fn run(
    executor: Arc<Executor>,
    jobs: Vec<JobConfig>,
    shutdown_timeout: u64,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let origin = Utc::now();
    let mut scheduled: Vec<_> = jobs
        .into_iter()
        .filter(|j| j.enabled)
        .map(|config| {
            let next = config
                .schedules
                .iter()
                .map(|s| compute_next(s, origin, origin))
                .collect();
            ScheduledJob { config, next }
        })
        .collect();
    let (force_tx, force_rx) = watch::channel(false);
    let mut tasks = JoinSet::new();
    log::info!("Scheduler started with {} jobs", scheduled.len());
    loop {
        if *shutdown.borrow() {
            break;
        }
        let now = Utc::now();
        for sj in &mut scheduled {
            if *shutdown.borrow() {
                break;
            }
            // Coalesce overlapping schedules within a dispatch pass. Never replay a backlog.
            let mut due = false;
            for (s, next) in sj.config.schedules.iter().zip(&mut sj.next) {
                if let Some(at) = *next {
                    if at <= now {
                        if now - at <= TimeDelta::seconds(2) && allowed(s, at) && allowed(s, now) {
                            due = true;
                        } else if now - at > TimeDelta::seconds(2) {
                            log::warn!("{}: missed occurrence at {at}", sj.config.name);
                        }
                        *next = compute_next(s, origin, now);
                    }
                }
            }
            if due {
                executor.dispatch(
                    &mut tasks,
                    sj.config.clone(),
                    shutdown.clone(),
                    force_rx.clone(),
                );
            }
        }
        let now = Utc::now();
        let delay = scheduled
            .iter()
            .flat_map(|j| j.next.iter().flatten())
            .min()
            .map(|t| (*t - now).to_std().unwrap_or_default())
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_secs(1));
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(e)) = result { log::error!("Job task failed: {e}"); }
            }
            _ = tokio::time::sleep(delay) => {}
        }
    }
    log::info!("Shutdown: draining jobs for up to {shutdown_timeout}s");
    let drain = async {
        while let Some(result) = tasks.join_next().await {
            if let Err(e) = result {
                log::error!("Job task failed: {e}");
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(shutdown_timeout), drain)
        .await
        .is_err()
    {
        let _ = force_tx.send(true);
        while let Some(result) = tasks.join_next().await {
            if let Err(e) = result {
                log::error!("Job task failed: {e}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn time(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }
    fn schedule(kind: ScheduleKind) -> ScheduleConfig {
        ScheduleConfig {
            kind,
            weekdays: vec![],
            between: None,
        }
    }
    #[test]
    fn anchored_intervals_do_not_skip_days() {
        let now = time("2026-03-04T01:00:00Z");
        let s = schedule(ScheduleKind::Interval {
            secs: 86400,
            at_hm: Some((2, 0)),
        });
        let first = compute_next(&s, now, now).unwrap();
        assert_eq!(first, time("2026-03-04T02:00:00Z"));
        assert_eq!(
            compute_next(&s, now, first + TimeDelta::seconds(1)).unwrap(),
            time("2026-03-05T02:00:00Z")
        );
    }
    #[test]
    fn interval_does_not_drift() {
        let origin = time("2026-03-04T01:00:00Z");
        let s = schedule(ScheduleKind::Interval {
            secs: 60,
            at_hm: None,
        });
        assert_eq!(
            compute_next(&s, origin, origin + TimeDelta::seconds(121)),
            Some(origin + TimeDelta::seconds(180))
        );
    }
    #[test]
    fn daily_is_strictly_future() {
        let now = time("2026-03-04T12:30:00Z");
        let s = schedule(ScheduleKind::Daily {
            hour: 12,
            minute: 30,
        });
        assert_eq!(compute_next(&s, now, now), Some(now + TimeDelta::days(1)));
    }
    #[test]
    fn overnight_window_and_weekdays() {
        let mut s = schedule(ScheduleKind::Daily { hour: 1, minute: 0 });
        s.between = Some((22 * 3600, 2 * 3600));
        s.weekdays = vec![3]; // Wednesday
        assert!(allowed(&s, time("2026-03-04T01:00:00Z")));
        assert!(allowed(&s, time("2026-03-04T22:00:00Z")));
        assert!(!allowed(&s, time("2026-03-04T02:00:00Z")));
        assert!(!allowed(&s, time("2026-03-05T01:00:00Z")));
    }
    #[test]
    fn cron_unix_sunday_and_or() {
        let now = time("2026-03-04T00:00:00Z");
        for dow in ["0", "7", "SUN"] {
            assert_eq!(
                CronSpec::parse(&format!("0 2 * * {dow}"))
                    .unwrap()
                    .next(now),
                Some(time("2026-03-08T02:00:00Z"))
            );
        }
        let expr = CronSpec::parse("0 2 5 * 0").unwrap();
        assert_eq!(expr.next(now), Some(time("2026-03-05T02:00:00Z")));
        assert_eq!(
            expr.next(time("2026-03-05T02:00:00Z")),
            Some(time("2026-03-08T02:00:00Z"))
        );
        assert!(CronSpec::parse("* * * * */0").is_err());
        assert!(CronSpec::parse("* * * * 9").is_err());
    }
    #[test]
    fn exhausted_cron_is_not_rescheduled() {
        let spec = CronSpec::parse("0 0 0 1 1 * 2020").unwrap();
        assert!(spec.next(time("2026-03-04T00:00:00Z")).is_none());
    }
}
