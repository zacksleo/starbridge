"""Run the managed login hook in disposable homes only."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

import ohos_agent as agent


class AgentStartup(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="starbridge login ")
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        helper = self.home / 'test helper.py'
        helper.write_text('from pathlib import Path\nimport sys\nPath(__file__).with_name("ran").write_text(sys.argv[1])\n')
        self.ran = self.home / 'ran'
        patch = mock.patch.object(agent, "__file__", str(helper))
        patch.start()
        self.addCleanup(patch.stop)

    def test_idempotent_and_reversible(self):
        profile = self.home / ".zshrc"
        original = b"export EXISTING=ok\n"
        profile.write_bytes(original)
        agent.configure_autostart(self.home, True)
        agent.configure_autostart(self.home, True)
        self.assertEqual(profile.read_text().count(agent.BEGIN), 1)
        self.assertFalse((self.home / ".bash_profile").exists())
        agent.configure_autostart(self.home, False)
        self.assertEqual(profile.read_bytes(), original)

    def test_damaged_hook_does_not_overwrite_other_settings(self):
        profile = self.home / ".bash_profile"
        original = agent.BEGIN + "\nexport IMPORTANT=1\n"
        profile.write_text(original)
        with self.assertRaises(RuntimeError):
            agent.configure_autostart(self.home, True)
        self.assertEqual(profile.read_text(), original)
        self.assertFalse((self.home / ".zshrc").exists())

    def test_no_trailing_newline_and_later_edits(self):
        profile = self.home / ".zshrc"
        profile.write_bytes(b"export EXISTING=ok")
        agent.configure_autostart(self.home, True)
        agent.configure_autostart(self.home, True)
        agent.configure_autostart(self.home, False)
        self.assertEqual(profile.read_bytes(), b"export EXISTING=ok")
        profile.write_bytes(b"export EXISTING=ok\n")
        agent.configure_autostart(self.home, True)
        with profile.open("ab") as f:
            f.write(b"export OTHER=later\n")
        agent.configure_autostart(self.home, False)
        self.assertEqual(profile.read_bytes(), b"export EXISTING=ok\nexport OTHER=later\n")

    def test_autostart_requires_opt_in_session_and_no_stop(self):
        with mock.patch.object(agent, "ROOT", self.home), mock.patch.object(agent, "running", return_value=None), \
                mock.patch.object(agent, "PID", self.home / "pid"), mock.patch.object(agent, "boot_id", return_value="boot1"), \
                mock.patch.object(agent.subprocess, "Popen") as launch:
            launch.return_value.pid = 42
            launch.return_value.wait.side_effect = subprocess.TimeoutExpired("agent", 3)
            agent.manage("autostart")
            (self.home / "autostart").touch()
            agent.manage("autostart")
            (self.home / "session.enc").touch()
            agent.manage("stop")
            agent.manage("autostart")
            launch.assert_not_called()
            with mock.patch.object(agent, "boot_id", return_value="boot2"):
                agent.manage("autostart")
            launch.assert_called_once()
            self.assertTrue((self.home / "started-by").read_text().startswith("autostart "))
            self.assertEqual(launch.call_args.kwargs["env"]["STARBRIDGE_AGENT_CHILD"], "1")

    def test_interactive_shell_only(self):
        (self.home / ".bash_profile").touch()
        agent.configure_autostart(self.home, True)
        for shell, filename, flags in [("zsh", ".zshrc", ["-f"]), ("bash", ".bash_profile", ["--norc"])]:
            if not shutil.which(shell):
                continue
            for env, expected in [({}, True), ({"SSH_CONNECTION": "remote"}, False),
                                  ({"STARBRIDGE_AGENT_CHILD": "1"}, False)]:
                with self.subTest(shell=shell, env=env):
                    self.ran.unlink(missing_ok=True)
                    subprocess.run([shell, *flags, "-i", "-c", f'. "$HOME/{filename}"; wait'],
                                   env={"HOME": str(self.home), "PATH": os.environ["PATH"], **env},
                                   capture_output=True, timeout=10, check=True)
                    self.assertEqual(self.ran.exists(), expected)
                    if expected:
                        self.assertEqual(self.ran.read_text(), "autostart")

    def test_manual_stop_is_specific_to_boot(self):
        with mock.patch.object(agent, "ROOT", self.home):
            (self.home / 'stopped-boot').write_text('boot-1')
            with mock.patch.object(agent, 'boot_id', return_value='boot-1'):
                self.assertTrue(agent.manually_stopped())
            with mock.patch.object(agent, 'boot_id', return_value='boot-2'):
                self.assertFalse(agent.manually_stopped())


if __name__ == '__main__':
    unittest.main()
