# Tests, GitHub Actions and releases

[Русский](../ru/testing.md) · [Home](../../README.md)

## Initial source bundle / bootstrap

This bundle was prepared without access to a Rust toolchain or crates.io. The lockfile and rustfmt output therefore must be generated on a Linux/WSL machine or in GitHub Actions before release. Nothing in this archive claims successful compilation or tests.

Local preparation:

```bash
cargo generate-lockfile
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release
python3 tests/smoke.py --bin target/release/flacron
sudo python3 tests/smoke.py --bin target/release/flacron Smoke.test_run_as_drops_uid_gid_and_supplementary_groups
```

Python uses only the standard library. The suite creates temporary configuration/state/log directories and runs harmless shell commands. Run the root credential test only on a trusted isolated machine. The non-root suite skips the root test and vice versa. No actual maintenance/reboot/backup is performed. Rust unit tests cover duration and clock parsing, config/graph validation, anchored and unanchored intervals, midnight windows, Unix cron, exhausted schedules, reservations, dependencies, journal rotation/recovery and PID locking. Integration tests exercise actual subprocesses, retries, overlap, group cancellation, concurrency and credential switching.

## GitHub Actions

- `CI`: native Ubuntu x86_64 stable + Rust 1.85, and ARM64 stable; lockfile, fmt, Clippy, unit tests, release build, config checks, integration and systemd validation. The first run without Cargo.lock creates a temporary lockfile and formats in CI; the x86 stable job uploads `bootstrap-source` with `Cargo.lock` and `src/`. This is a bootstrap exception, not the normal format gate.
- `Bootstrap source`: manually generates `Cargo.lock` and formatted `src/`, uploads artifact without write permission; useful when developing on Windows without WSL.
- `Dependency audit`: RustSec check, weekly and on dependency changes. `serde_yaml` is retained from the prototype; upstream is unmaintained. Evaluate the audit warning and plan a parser migration rather than suppressing it silently.
- `Release`: on a version tag, requires committed lockfile and clean rustfmt, repeats lint/tests on both architectures, builds packages and checks SHA-256 before publishing. Release binaries target Ubuntu 24.04 glibc. No release is published if either build job fails.
- Dependabot checks Cargo and GitHub Actions weekly.

### Windows PowerShell, GitHub CLI

After creating/pushing the repo to `SashaAkana/flacron`, use the Actions tab or GH CLI. Example from the repo root:

```powershell
gh auth status
gh workflow run bootstrap.yml --ref main
gh run list --workflow bootstrap.yml --limit 5
# Replace RUN_ID with the completed bootstrap run ID shown above.
gh run download RUN_ID -n bootstrap-source -D .bootstrap
Copy-Item .bootstrap\Cargo.lock .\Cargo.lock
Copy-Item .bootstrap\src\* .\src\ -Recurse -Force
Remove-Item .bootstrap -Recurse -Force
git add Cargo.lock src
git commit -m "chore: lock dependencies and format source"
git push
gh run list --workflow ci.yml --limit 5
```

Review diffs before commit. If CI finds compile/lint/test errors, fix them before tagging. Avoid using `gh release create` separately: the tag workflow owns publication.

```powershell
git tag -a v0.1.0 -m "Flacron 0.1.0"
git push origin v0.1.0
```

Only tag after CI passes with the committed lockfile, the audit is reviewed and a real Linux smoke test is satisfactory. If the repository owner/name differs, update README badge links. Hosted ARM64 runner access depends on GitHub repository/account eligibility; if unavailable, use an appropriate ARM runner rather than publishing an untested native build. Workflows use version tags/branches for third-party actions; for stricter supply-chain control, pin reviewed full commit SHAs.
