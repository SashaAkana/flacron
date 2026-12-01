# Architecture and failure semantics

[Русский](../ru/architecture.md) · [Home](../../README.md)

```mermaid
flowchart TD
  C[YAML config] --> S[UTC scheduler]
  S --> R[Atomic reservation registry]
  R --> E[Tokio JoinSet / executor]
  E --> P[Linux process group]
  E --> J[Serialized JSONL journal]
  P --> L[Job log]
  H[SIGINT / SIGTERM] --> S
  H --> E
  J --> O[Startup orphan scan]
```

- `config`: strict parsing, bounded durations and concurrency, graph validation and cron normalization.
- `scheduler`: per-entry UTC cursor, fixed intervals, calendar computation, filters and coalescing. A short maximum sleep allows wall-clock changes to be noticed. It does not keep a durable cursor.
- `executor`: reservation is acquired synchronously before spawning an async task. A count per job and global count cover all attempts and retry waits. RAII releases the slot even when a task errors. Prerequisite readiness is checked under the same mutex.
- `state`: serialized JSONL writes in a blocking worker, `sync_data()` per event; startup reads the current and previous file, ignoring malformed records with warnings.
- `logging`: daemon stderr/file logging and direct command stdout/stderr redirection. Job log rotation happens before an attempt and requires non-overlap.
- `main`: Linux `flock`, signal handling and CLI; no polling of stale PIDs to decide whether to start.

## Attempt lifecycle

```text
reserve invocation (UUID)
  attempt 0: started -> spawned -> finished | failed | timeout | cancelled
  attempt 1: started -> spawned -> ...   # only after failure, if allowed
release reservation, update last completed outcome
```

`started` is a journaled intent before spawn, `spawned` records PID. A preparation/spawn failure has no `spawned` event. Each attempt is identified by `(run_id, attempt)`; `run_id` is shared by retries. `finished` means exit status success, not application-level correctness. A `skipped` event is recognized for compatibility, but runtime overlap/dependency/capacity skips are written to the daemon log, not JSONL.

Example records (abridged):

```jsonl
{"timestamp":"2026-03-04T02:00:00Z","job_name":"backup","run_id":"e1f40e72-3ec3-43c0-8d77-189e4c77657f","attempt":0,"event":"started"}
{"timestamp":"2026-03-04T02:00:01Z","job_name":"backup","run_id":"e1f40e72-3ec3-43c0-8d77-189e4c77657f","attempt":0,"event":"spawned","pid":12345}
{"timestamp":"2026-03-04T02:00:05Z","job_name":"backup","run_id":"e1f40e72-3ec3-43c0-8d77-189e4c77657f","attempt":0,"event":"finished","pid":12345,"exit_code":0,"duration_ms":4000}
```

The state threshold is **soft**: rotate to `<state_file>.old` only with no outstanding attempt; retain one previous file. A long-running attempt or a busy workload may delay rotation indefinitely. A torn final line is delimited on restart, not silently concatenated with new records. Old records without IDs are best-effort per job name within the legacy window.

On restart, unmatched intents/starts/spawns in the retained journal are marked `orphaned`. This means the final state is unknown, not that the PID has been proven dead. Flacron never kills a PID read from history, never resumes a command and does not replay missed schedules. This design does not provide exactly-once execution. If a daemon crashes, processes may still run outside its control. Use idempotent jobs and systemd cgroup cleanup.

## Process and shutdown semantics

Commands run in their own process groups. On timeout or drain deadline, Flacron sends SIGKILL to the group and reaps its direct child. SIGTERM/SIGINT stops dispatch, cancels retry waits, and drains tracked tasks. The timeout bounds the drain phase, not stuck filesystem I/O, uninterruptible kernel operations or cleanup after the deadline. Systemd provides an external stop timeout.

Commands must stay in the foreground and wait for their own children. Detached processes (`setsid`, double-fork, daemonizing commands) and background processes left behind after successful shell exit are not managed as jobs. A process group is not a sandbox, container or privilege boundary. `run_as` clears supplementary groups, sets GID and UID with checked results and sets Linux `no_new_privs`; target-specific HOME/USER/LOGNAME and a minimal PATH are supplied before explicit environment overrides. Configuration, commands, runtime directories and filesystem aliases must be trusted by the daemon administrator.

## Non-goals / future work

No distributed execution, persistent queue, web UI, local/IANA timezone support or DST policy in this version. No transactional journal across machine power loss, hard storage quota, metrics endpoint or automatic recovery of live processes. Logging and process creation can still involve synchronous OS work. Journal reads currently collect retained history in memory. Treat this as a release candidate until CI and representative deployment tests pass.
