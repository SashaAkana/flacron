# Configuration

[Русский](../ru/configuration.md) · [Home](../../README.md)

Use a trusted YAML file. `flacron validate config.yml` parses and checks it without executing jobs. Relative paths resolve against the daemon's working directory, not the config file. Unknown keys are errors. See the complete [example](../../config.yml).

## Top-level fields

| Field | Default | Meaning |
|---|---|---|
| `log_dir` | required | Daemon and default job log directory. |
| `state_file` | required | JSONL journal path. |
| `pid_file` | required | Persistent advisory lock file (not just a PID probe). |
| `state_max_size` | 104857600 | Positive byte threshold for soft rotation. |
| `recovery_window_hours` | 1 | Lookback for legacy records without run IDs; 0–8784. New records are scanned across retained journals regardless of age. |
| `shutdown_timeout` | 30 | Drain time in seconds, 0–3600. |
| `max_concurrent_jobs` | 32 | Active invocations including retries; 1–1024. Excess triggers are skipped. |
| `jobs` | required | List (may be empty). |

## Job fields

| Field | Default | Meaning |
|---|---|---|
| `name` | required | Unique 1–128 ASCII letters/digits/underscore/hyphen; `flacron` reserved. |
| `command` | required | Nonempty `/bin/sh -c` command. |
| `description` | absent | Human-readable note. |
| `enabled` | true | Disabled jobs are not dispatched. |
| `timeout` | absent | Maximum running time per attempt. |
| `working_dir` | daemon cwd | Child cwd; for `run_as`, defaults to target home. |
| `run_as` | absent | Existing non-root account; requires a root daemon at execution. |
| `prevent_overlap` | false | Reserve job name through all attempts and delays. |
| `environment` | `{}` | String-to-string environment overrides. |
| `log_file` | `<log_dir>/<name>.log` | Output log path, distinct per job. |
| `log_max_size` | absent | Positive soft byte threshold, requires `prevent_overlap: true`. |
| `depends_on` | `[]` | Readiness prerequisites, see below. |
| `max_retries` | 0 | Extra attempts after failures, 0–100. |
| `retry_delay` | absent | Positive delay; absent means immediate retry. |
| `every`, `at`, `cron`, `weekdays`, `between`, `schedules` | absent | Choose exactly one schedule form, see below. |

Duration values support `30s`, `10m`, `1h`, `2d`, `1w` or `5.minutes`, `1.hour`, `2.days`, `1.week`, including singular/plural seconds/minutes/hours/days/weeks. Allowed range: 1 second–366 days. `timeout` and `retry_delay` are duration strings, not bare numbers.

## Schedules (UTC)

- `every: 5m`: fixed cadence from daemon startup; first run after one interval. No drift from previous completion.
- `at: '12:30'`: daily at 12:30 UTC. `3:30 pm`, `noon`, `midnight` also work; AM/PM requires hour 1–12.
- `every: 24h` + `at: '02:00'`: fixed interval anchored at 1970-01-01 02:00 UTC. Next strictly future occurrence, so starting at 01:00 does not skip today's 02:00. For intervals not dividing a day evenly, the wall-clock time changes naturally; for multi-day intervals, the epoch fixes the phase.
- `cron: '0 2 * * 0'`: five-field Unix `minute hour day-of-month month day-of-week`; Sunday 0 or 7. Both restricted day fields use OR (a field beginning with `*` is considered wildcard for this rule). Day names and numeric lists/ranges/steps supported. Six/seven-field expressions use the [`cron` crate](https://docs.rs/cron/0.12.1/cron/) native syntax including seconds, optional year, Sunday=1, and AND for day fields. No macros.
- `weekdays: [1,2,3,4,5]`: filter the actual UTC date (Sunday=0; Saturday=6); empty means every day.
- `between: ['22:00','02:00']`: start inclusive, end exclusive, wraps midnight. Equal boundaries are rejected. Weekday filters apply to each actual UTC date, not the night window's starting date.

Use either top-level schedule fields, or a nonempty `schedules` list, never both. `cron` cannot be combined with `every` or `at` within one entry. Example:

```yaml
schedules:
  - every: 5m
    weekdays: [1, 2, 3, 4, 5]
    between: ['09:00', '18:00']
  - every: 15m
    between: ['18:00', '23:00']
```

Filtered, overlapping or over-capacity occurrences are not queued. The scheduler coalesces simultaneous due entries for one job. Triggers more than two seconds late are skipped; no backfill or persistent schedule cursor. Clock corrections backwards can delay pending triggers. `next` reports raw trigger and filter result; for unanchored intervals its origin is the CLI invocation time, not the running daemon's origin.

## Dependencies and retries

`depends_on: [prepare]` means `prepare` must have completed successfully in this daemon session, its latest **completed invocation** must be successful, and it must not be active at dispatch. A failing invocation invalidates readiness. No automatic upstream invocation, waiting queue, same-cycle barrier or persisted dependency status. Jobs are visited in YAML order; a prerequisite due in the same pass may affect readiness depending on that order. Use staggered schedules and `prevent_overlap: true` for prerequisites. Unknown, duplicate, self/cyclic or disabled prerequisites of enabled jobs are rejected.

`max_retries: 2` permits at most three attempts (0, 1, 2). Nonzero exit, timeout or command-preparation/spawn failure can retry; success ends the invocation immediately. Internal journal errors stop the invocation. Shutdown cancels retry delays and prevents new retries; running commands drain until the deadline.

## Compatibility with the prototype

The archive originally declared 1.0.0, but this public candidate resets to 0.1.0. Strict unknown-key validation, fixed anchor semantics, log rotation constraints, five-field cron interpretation, dependency gates and retry-on-failure are intentional behavior changes. Back up the journal and validate existing config before migrating. Do not mix multiple daemons or external writers with one journal/lock. Use trusted, distinct paths (including `.old` rotation names); lexical checks cannot detect all filesystem aliases.
