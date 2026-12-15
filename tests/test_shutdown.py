"""Quitting never cuts off an apply: the server stops only once nothing is being written to Serato."""

from __future__ import annotations

import os
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from serato_crates import server

REPO = Path(__file__).resolve().parent.parent


class StopWhenIdle(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.state = server.AppState(Path(self._tmp.name))
        self.exits = []

    def stop(self, timeout):
        return threading.Thread(target=self.state.stop_when_idle, kwargs={"timeout": timeout, "exit": self.exits.append}, daemon=True)

    def test_an_apply_in_progress_finishes_first(self):
        self.state.apply_lock.acquire()  # an apply is writing
        t = self.stop(5)
        t.start()
        time.sleep(0.3)
        self.assertEqual(self.exits, [])  # still waiting
        self.state.apply_lock.release()  # the apply is done
        t.join(2)
        self.assertEqual(self.exits, [0])
        self.assertFalse(self.state.apply_lock.acquire(blocking=False))  # and no new one can start

    def test_it_quits_anyway_after_the_timeout(self):
        self.state.apply_lock.acquire()
        t = self.stop(0.2)
        t.start()
        t.join(2)
        self.assertEqual(self.exits, [0])

    def test_a_restore_cannot_run_during_an_apply(self):
        # Serato's folders pointed at empty temporary ones: nothing real is ever in reach.
        tmp = Path(self._tmp.name)
        for name, value in (("SERATO_LIBRARY", tmp / "serato"), ("SERATO_BACKUPS", tmp / "backups")):
            old = getattr(server, name)
            setattr(server, name, value)
            self.addCleanup(setattr, server, name, old)
        (tmp / "backups" / "x").mkdir(parents=True)
        self.state.apply_lock.acquire()
        with self.assertRaises(server.ApplyError):
            self.state.restore_serato(str(tmp / "backups" / "x"))
        self.state.apply_lock.release()


class Sigterm(unittest.TestCase):
    def test_sigterm_stops_an_idle_server_at_once(self):
        with tempfile.TemporaryDirectory() as tmp, socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
            probe.close()
            proc = subprocess.Popen(
                [sys.executable, "-B", str(REPO / "app.py"), "--port", str(port), "--no-browser", "--data-dir", tmp],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                for _ in range(100):  # until it listens
                    with socket.socket() as s:
                        if s.connect_ex(("127.0.0.1", port)) == 0:
                            break
                    time.sleep(0.05)
                os.kill(proc.pid, signal.SIGTERM)
                self.assertEqual(proc.wait(timeout=5), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()


if __name__ == "__main__":
    unittest.main()
