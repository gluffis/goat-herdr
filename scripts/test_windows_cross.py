import unittest
from unittest.mock import patch

from scripts import windows_cross


class WindowsCrossTests(unittest.TestCase):
    def test_lint_installs_target_then_runs_windows_clippy(self):
        with patch.object(windows_cross.subprocess, "run") as run:
            windows_cross.lint()
        self.assertEqual(run.call_count, 2)
        target_add, clippy = (call.args[0] for call in run.call_args_list)
        self.assertEqual(target_add, ["rustup", "target", "add", windows_cross.TARGET])
        self.assertEqual(clippy[:2], ["cargo", "clippy"])
        self.assertIn("--tests", clippy)
        self.assertEqual(clippy[clippy.index("--bin") + 1], "goat-herdr")
        self.assertEqual(clippy[clippy.index("--target") + 1], "x86_64-pc-windows-msvc")
        self.assertEqual(clippy[-2:], ["-D", "warnings"])

    def test_lint_needs_no_sdk_or_extra_environment(self):
        for command in windows_cross.lint_commands():
            joined = " ".join(command).lower()
            for word in ("zig", "xwin", "libc", "sdk"):
                self.assertNotIn(word, joined)

    def test_lint_stops_at_first_failure(self):
        error = windows_cross.subprocess.CalledProcessError(3, ["rustup"])
        with patch.object(windows_cross.subprocess, "run", side_effect=error) as run:
            with self.assertRaises(windows_cross.subprocess.CalledProcessError):
                windows_cross.lint()
        run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
