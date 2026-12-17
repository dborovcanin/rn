"""Exercise memory-load's preflight without applying memory pressure."""

import os
from pathlib import Path
import runpy
import socket
import tempfile
import unittest
from unittest.mock import patch


script = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/memory-load.py"))


class MemoryLoadTest(unittest.TestCase):
    def test_uses_the_runtime_socket_and_rejects_a_different_program(self):
        with tempfile.TemporaryDirectory() as runtime, patch.dict(os.environ, XDG_RUNTIME_DIR=runtime):
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(os.path.join(runtime, "rn.sock"))
                server.listen()
                self.assertEqual(script["daemon"](), os.getpid())
                with self.assertRaisesRegex(SystemExit, "unexpected process"):
                    script["preflight"]()
            with self.assertRaisesRegex(SystemExit, "cannot reach rn-daemon"):
                script["preflight"]()

    def test_missing_daemon_metrics_stop_before_load(self):
        preflight = script["preflight"]
        with patch.dict(preflight.__globals__, daemon=os.getpid, stall=lambda: 0, meminfo=lambda: (0, 0)):
            with patch("builtins.open", unittest.mock.mock_open(read_data="State: Z (zombie)\n")):
                with self.assertRaisesRegex(SystemExit, "VmRSS"):
                    preflight()


if __name__ == "__main__":
    unittest.main()
