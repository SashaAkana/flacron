#!/usr/bin/env python3
"""Linux black-box tests; no third-party Python packages or real maintenance jobs."""
import argparse
import json
import os
from pathlib import Path
import pwd
import signal
import subprocess
import tempfile
import time
import unittest
import uuid

BIN = None


def wait_for(predicate, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError("condition did not become true before deadline")


def process_active(pid):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
        return stat.rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


class Smoke(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="flacron-test-")
        self.root = Path(self.tmp.name)
        self.path = self.root / "config.yml"
        self.daemon = None
        self.log = None
        self.sessions = set()

    def tearDown(self):
        # Clean up even when a test fails. The journal only contains our test jobs.
        try:
            if self.daemon is not None and self.daemon.poll() is None:
                self.daemon.terminate()
                try:
                    self.daemon.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    self.daemon.kill()
                    self.daemon.wait(timeout=3)
            # Restrict cleanup to sessions created by this test, never a PID
            # from a recovery journal (which could refer to unrelated processes).
            for entry in Path("/proc").iterdir():
                if not entry.name.isdigit():
                    continue
                pid = int(entry.name)
                try:
                    if os.getsid(pid) in self.sessions:
                        pgid = os.getpgid(pid)
                        if pgid != os.getpgrp() and os.getsid(pid) in self.sessions:
                            os.killpg(pgid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        finally:
            if self.log is not None:
                self.log.close()
            self.tmp.cleanup()

    def config(self, jobs, **overrides):
        # JSON is a valid YAML subset; avoids PyYAML as a test dependency.
        cfg = dict(log_dir=str(self.root / "logs"), state_file=str(self.root / "state.jsonl"),
                   pid_file=str(self.root / "flacron.pid"), shutdown_timeout=2, jobs=jobs)
        cfg.update(overrides)
        self.path.write_text(json.dumps(cfg))

    def job(self, name, command, **kw):
        job = dict(name=name, command=command, every="1s", prevent_overlap=True)
        job.update(kw)
        return job

    def cli(self, mode):
        return subprocess.run([BIN, mode, str(self.path)], cwd=self.root, text=True,
                              capture_output=True, timeout=8)

    def start(self):
        self.log = (self.root / "daemon.log").open("w")
        self.daemon = subprocess.Popen([BIN, "run", str(self.path)], cwd=self.root,
                                       stdout=self.log, stderr=self.log, start_new_session=True)
        self.sessions.add(self.daemon.pid)
        wait_for(lambda: self.daemon.poll() is not None or "running" in self.cli("status").stdout)
        if self.daemon.poll() is not None:
            self.fail((self.root / "daemon.log").read_text())

    def stop(self):
        self.daemon.terminate()
        self.assertEqual(self.daemon.wait(timeout=10), 0, (self.root / "daemon.log").read_text())

    def events(self):
        events = []
        for path in [self.root / "state.jsonl.old", self.root / "state.jsonl"]:
            if not path.exists():
                continue
            for line in path.read_text(errors="replace").splitlines():
                try:
                    events.append(json.loads(line))
                except json.JSONDecodeError:
                    pass
        return events

    def event(self, job, kind):
        return next((e for e in self.events() if e["job_name"] == job and e["event"] == kind), None)

    def test_validate_next_are_side_effect_free(self):
        self.config([self.job("good", "echo test")])
        self.assertEqual(self.cli("validate").returncode, 0)
        self.assertIn("good #1:", self.cli("next").stdout)
        self.assertEqual(sorted(p.name for p in self.root.iterdir()), ["config.yml"])
        self.config([self.job("bad", "true", every="0s")])
        self.assertNotEqual(self.cli("validate").returncode, 0)

    def test_success_is_not_retried(self):
        self.config([self.job("good", "true", max_retries=3, retry_delay="1s")])
        self.start()
        finished = wait_for(lambda: self.event("good", "finished"))
        time.sleep(1.3)
        self.stop()
        attempts = [e for e in self.events() if e.get("run_id") == finished["run_id"] and e["event"] == "started"]
        self.assertEqual([e["attempt"] for e in attempts], [0])

    def test_failure_then_success_retries_once(self):
        self.config([self.job("retry", "if [ ! -e marker ]; then touch marker; exit 7; fi; exit 0", max_retries=3)])
        self.start()
        success = wait_for(lambda: self.event("retry", "finished"))
        self.stop()
        failures = [e for e in self.events() if e.get("run_id") == success["run_id"] and e["event"] == "failed"]
        self.assertEqual([e["exit_code"] for e in failures], [7])
        self.assertEqual(success["attempt"], 1)

    def test_timeout_kills_descendant(self):
        self.config([self.job("slow", "sleep 120 & echo $! > child.pid; wait", timeout="2s", every="3s")])
        self.start()
        pid = wait_for(lambda: int((self.root / "child.pid").read_text()) if (self.root / "child.pid").exists() and (self.root / "child.pid").stat().st_size else None)
        wait_for(lambda: self.event("slow", "timeout"))
        wait_for(lambda: not process_active(pid))
        self.stop()

    def test_overlap_coalescing_and_forced_shutdown(self):
        job = self.job("one", "sleep 120 & echo $! > child.pid; wait")
        del job["every"]
        job["schedules"] = [{"every": "1s"}, {"every": "1s"}]
        self.config([job], shutdown_timeout=1)
        self.start()
        spawned = wait_for(lambda: self.event("one", "spawned"))
        self.assertGreater(spawned["pid"], 0)
        pid = wait_for(lambda: int((self.root / "child.pid").read_text()) if (self.root / "child.pid").exists() and (self.root / "child.pid").stat().st_size else None)
        time.sleep(2.2)
        self.assertEqual(len([e for e in self.events() if e["event"] == "started"]), 1)
        self.stop()
        self.assertIsNotNone(self.event("one", "cancelled"))
        wait_for(lambda: not process_active(pid))

    def test_concurrent_runs_have_distinct_ids_and_capacity_limit(self):
        self.config([self.job("many", "sleep 120", prevent_overlap=False)], max_concurrent_jobs=2, shutdown_timeout=0)
        self.start()
        wait_for(lambda: len([e for e in self.events() if e["event"] == "spawned"]) >= 2)
        time.sleep(1.2)
        spawned = [e for e in self.events() if e["event"] == "spawned"]
        self.assertEqual(len(spawned), 2)
        self.assertEqual(len({e["run_id"] for e in spawned}), 2)
        self.stop()
        self.assertEqual(len([e for e in self.events() if e["event"] == "cancelled"]), 2)

    def test_instance_lock(self):
        self.config([])
        self.start()
        self.assertNotEqual(self.cli("run").returncode, 0)
        self.assertIn("running", self.cli("status").stdout)
        self.stop()
        self.assertIn("stopped", self.cli("status").stdout)
        self.assertTrue((self.root / "flacron.pid").exists())

    def test_dependency_gate(self):
        self.config([self.job("dependent", "true", depends_on=["base"], every="2s"),
                     self.job("base", "true", every="3s")])
        self.start()
        dependent = wait_for(lambda: self.event("dependent", "finished"))
        base = self.event("base", "finished")
        self.assertIsNotNone(base)
        self.assertLess(base["timestamp"], dependent["timestamp"])
        self.stop()

    def test_recovery_does_not_signal_pid_or_duplicate_orphans(self):
        self.config([])
        run_id = str(uuid.uuid4())
        old = dict(timestamp="2025-01-01T00:00:00Z", job_name="old", event="spawned", run_id=run_id, attempt=0, pid=os.getpid())
        (self.root / "state.jsonl.old").write_text(json.dumps(old) + "\n")
        self.start()
        wait_for(lambda: self.event("old", "orphaned"))
        self.stop()
        self.log.close()
        self.start()
        time.sleep(0.2)
        self.stop()
        self.assertEqual(len([e for e in self.events() if e["event"] == "orphaned"]), 1)
        self.assertEqual(self.cli("history").returncode, 0)

    @unittest.skipUnless(os.geteuid() == 0, "root-only credential regression")
    def test_run_as_drops_uid_gid_and_supplementary_groups(self):
        account = pwd.getpwnam("nobody")
        self.root.chmod(0o755)
        self.config([self.job("identity", "id -u; id -g; id -G; grep NoNewPrivs /proc/self/status", run_as="nobody", working_dir="/tmp")])
        self.start()
        wait_for(lambda: self.event("identity", "finished"))
        self.stop()
        lines = (self.root / "logs" / "identity.log").read_text().splitlines()
        self.assertEqual(lines[:3], [str(account.pw_uid), str(account.pw_gid), str(account.pw_gid)])
        self.assertEqual(lines[3].split()[-1], "1")

    @unittest.skipIf(os.geteuid() == 0, "non-root credential regression")
    def test_run_as_fails_closed_without_root(self):
        self.config([self.job("identity", "touch forbidden", run_as="nobody", working_dir=str(self.root))])
        self.start()
        failure = wait_for(lambda: self.event("identity", "failed"))
        self.stop()
        self.assertIn("root daemon", failure["error"])
        self.assertFalse((self.root / "forbidden").exists())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", required=True, type=lambda s: str(Path(s).resolve()))
    args, unittest_args = parser.parse_known_args()
    BIN = args.bin
    unittest.main(argv=[__file__, *unittest_args], verbosity=2)
