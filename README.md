# Flacron

> Time is a flat circle. Your jobs don't have to be.

[English](README.md) · [Русский](README.ru.md)

[![CI](https://github.com/SashaAkana/flacron/actions/workflows/ci.yml/badge.svg)](https://github.com/SashaAkana/flacron/actions/workflows/ci.yml) [![Audit](https://github.com/SashaAkana/flacron/actions/workflows/security.yml/badge.svg)](https://github.com/SashaAkana/flacron/actions/workflows/security.yml) [![Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

A small Linux task scheduler written in Rust. Human-readable YAML, predictable UTC scheduling, process groups and a JSONL execution journal. For jobs that have outgrown a crontab, but don't need an orchestration platform.

```yaml
jobs:
  - name: heartbeat
    command: 'echo meow'
    every: 5s
    prevent_overlap: true
    timeout: 2s
```

A job snippet; see [config.yml](config.yml) for a complete runnable configuration. No database, web UI or cluster required.

## What it does

- Ruby-style intervals, daily times, Unix cron and multiple schedules per job.
- Weekday filters and time windows, including windows crossing midnight.
- Atomic overlap prevention, bounded concurrency and retries only after failure.
- Per-attempt UUID-based journal, output logs and orphan detection after restart.
- Linux process-group cancellation, checked credential dropping, and single-instance locking.
- Read-only `validate`, `next`, `status` and `history` commands.

## Try it (without touching production)

On Linux or WSL2, with Rust 1.85+ and Cargo:

```bash
cargo build --release
./target/release/flacron validate config.yml
./target/release/flacron next config.yml
./target/release/flacron run config.yml
```

The included demo writes harmless heartbeat logs to local directories. Stop it with Ctrl+C. `next` displays raw upcoming triggers and whether their filters pass, not a guarantee of execution.

For a checked-out release containing `Cargo.lock`, use `cargo build --release --locked`.

## The boring bits, with some personality

- [Configuration](docs/en/configuration.md) — every field and the exact schedule semantics.
- [Architecture](docs/en/architecture.md) — dispatch, state, failures and limitations.
- [Build & install](docs/en/operations.md) — systemd, logs, security and upgrades.
- [Tests & releases](docs/en/testing.md) — Rust, Python, Actions and release preparation.
- [Changelog](CHANGELOG.md) · [Security](SECURITY.md)

Flacron is a personal Flamy Studio project, not a drop-in replacement for cron or systemd timers. Linux only; scheduling is UTC, dependencies are readiness gates, and missed runs are not replayed. See the architecture notes before deployment.

## License

[Apache License 2.0](LICENSE). Original MIT notice retained in [LICENSE-MIT-original](LICENSE-MIT-original).

---

Your server has plans. Now they're in YAML.
