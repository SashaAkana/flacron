# Build, install and operate

[Русский](../ru/operations.md) · [Home](../../README.md)

## Build and local run

Linux (x86_64 / aarch64), Rust 1.85+ and Cargo. WSL2 is suitable for development on Windows; the binary is not a native Windows executable. From a checked-out release:

```bash
cargo build --release --locked
./target/release/flacron --version
./target/release/flacron validate config.yml
./target/release/flacron run config.yml
```

If working from the initial source bundle without a lockfile, see [testing and bootstrap](testing.md). The release workflow builds native glibc binaries on Ubuntu 24.04; compatibility with older glibc distributions is not promised. Build from source on those systems. Verify the SHA-256 file of a downloaded release with `sha256sum -c <archive>.sha256` in the same directory.

## Systemd deployment

The supplied service runs as a dedicated unprivileged user. On a disposable Linux VM first:

```bash
sudo useradd --system --user-group --home-dir /var/lib/flacron --shell /usr/sbin/nologin flacron
sudo install -m 0755 target/release/flacron /usr/local/bin/flacron
sudo install -d -m 0755 /etc/flacron
sudo install -o root -g flacron -m 0640 packaging/config.yml /etc/flacron/config.yml
sudo install -m 0644 packaging/flacron.service /etc/systemd/system/flacron.service
sudo -u flacron /usr/local/bin/flacron validate /etc/flacron/config.yml
sudo systemctl daemon-reload
sudo systemctl enable --now flacron
systemctl status flacron
sudo journalctl -u flacron -f
```

If the account already exists, skip its creation. systemd creates RuntimeDirectory, StateDirectory and LogsDirectory. The service restricts writable filesystem paths and home access; adjust the sandbox deliberately for jobs that need additional resources. The packaged unit is **not** suitable for `run_as` (root-only). Prefer one unprivileged service per trust boundary. Keep `TimeoutStopSec` greater than `shutdown_timeout` with cleanup margin.

## Inspection and updates

```bash
sudo -u flacron /usr/local/bin/flacron status /etc/flacron/config.yml
sudo -u flacron /usr/local/bin/flacron next /etc/flacron/config.yml
sudo -u flacron /usr/local/bin/flacron history /etc/flacron/config.yml
sudo systemctl stop flacron
```

`status` checks the lock, not job health. The PID file intentionally remains after stop: do not unlink/replace a locked inode. `history` reads the retained current and old journal; concurrent rotation may make a live read incomplete. The daemon has no hot reload; validate before restart. Back up configuration, binary and state before updates. Stop the old instance, install new binary, start and inspect logs; restore the saved binary and compatible configuration if necessary. A rollback to a prototype may not understand new event fields or schedule semantics.

Daemon logs: `flacron.log` and stderr/journald. Job stdout/stderr share one job log. A job rotation threshold is checked only before an attempt. For nonrotating jobs and daemon log, use disk monitoring and an external policy; a running process holds its file descriptor, so prefer a controlled stop/rotate/start to silently unlinking it. Never externally rotate or edit the state journal while running.

## Security checklist

- Root-owned configuration for privileged instances; no writable parent directories or symlink/hardlink aliases controlled by jobs. Never use a shared temporary directory for privileged runtime files.
- Use the supplied unprivileged unit unless root is necessary. For a manually configured root daemon, `run_as` must name a non-root account and commands/config must remain administrator-controlled. Supplementary groups are deliberately cleared, not initialized from the account database.
- The scheduler invokes a shell; do not concatenate untrusted input into `command`. No external API or network listener is included.
- Logs may contain secrets emitted by commands. Restrict access, retention and backups; new files use 0600, existing permissions are not automatically tightened.
- Use unique runtime paths, including rotation filenames; one state journal and lock per daemon. Avoid network filesystems and external writers.
- Validate configuration and test timeouts/permissions with safe commands on a VM before real backups or maintenance.

Uninstall: stop/disable the service, remove the unit and binary, run `systemctl daemon-reload`. Preserve state and config unless you explicitly intend to delete them.
