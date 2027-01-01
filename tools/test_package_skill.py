"""Exercise Skill packaging without downloading binaries or touching a user profile."""
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import fetch_runtime
import package_skill


class SkillPackageTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.rt = self.root / "runtime"
        self.rt.mkdir()
        suffix = ".exe" if os.name == "nt" else ""
        for name in ("starbridge", "starbridge-mcp"):
            (self.bin / (name + suffix)).write_bytes(name.encode())
        self.target = "windows-x86_64" if suffix else "linux-x86_64"
        manifest = "manifest.toml" if suffix else "manifest.linux-x86_64.toml"
        lock, = fetch_runtime.parse_manifest(package_skill.ROOT / "vendor" / manifest)
        record = {k: lock[k] for k in ("name", "platform", "version", "sha256", "url")}
        self.tools = ["tailscale" + suffix, "tailscaled" + suffix]
        for filename in self.tools + ["LICENSE", "secret.key", "session.enc"]:
            (self.rt / filename).write_bytes(filename.encode())
        record["file_sha256"] = {f: fetch_runtime.sha256(self.rt / f) for f in self.tools}
        record["license_sha256"] = fetch_runtime.sha256(self.rt / "LICENSE")
        (self.rt / "runtime-manifest.json").write_text(json.dumps([record]))
        (self.bin / "logs").mkdir()
        (self.bin / "config.json").write_text("private")

    def package(self, wizard=True):
        version = fetch_runtime.load_toml(package_skill.ROOT / "Cargo.toml")["workspace"]["package"]["version"]

        def output(cmd, **kwargs):
            if "setup" in cmd:
                return "setup --browser" if wizard else "setup"
            return f"{Path(cmd[0]).stem} {version}\n"

        with patch.object(package_skill, "host", return_value=self.target), \
                patch("subprocess.check_output", side_effect=output):
            return package_skill.package(self.bin, self.rt, self.root / "out")

    def test_allowlist(self):
        archive = self.package()
        dest = self.root / "extract"
        shutil.unpack_archive(archive, dest)
        skill = dest / "starbridge"
        self.assertTrue((skill / "SKILL.md").is_file())
        self.assertTrue((skill / "agents/openai.yaml").is_file())
        self.assertEqual(len([f for f in skill.rglob("*") if f.is_file()]), 8)
        self.assertEqual({f.name for f in (skill / "bin/runtime").iterdir()},
                         set(self.tools + ["runtime-manifest.json", "LICENSE"]))
        self.assertFalse((skill / "bin/config.json").exists())

    def test_rejects_stale_cli_without_wizard(self):
        with self.assertRaisesRegex(ValueError, "wizard"):
            self.package(wizard=False)

    def test_rejects_modified_runtime(self):
        (self.rt / self.tools[0]).write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "checksum"):
            self.package()



class ReleaseTests(unittest.TestCase):
    def test_matrix_and_locks(self):
        import skill_release as release
        self.assertEqual(len(set(release.PLATFORMS)), 8)
        for target in release.PLATFORMS:
            self.assertEqual(release.manifest(target)["platform"], target)
            self.assertIn(target, release.archive_name(target))

    def test_ohos_requires_correct_cpu_and_loader(self):
        from skill_release import check_binary
        arm = b"\x7fELF\x02\x01" + bytes(12) + b"\xb7\0"
        check_binary(arm, "ohos-arm64", runtime=True)
        with self.assertRaises(ValueError):
            check_binary(arm, "ohos-arm64")
        cli = arm + b"/lib/ld-musl-aarch64.so.1\0"
        check_binary(cli, "ohos-arm64")
        with self.assertRaises(ValueError):
            check_binary(cli, "ohos-x86_64")

    def test_apple_silicon_rejects_intel_macho(self):
        from skill_release import check_binary
        intel = bytes.fromhex("cffaedfe07000001")
        arm = bytes.fromhex("cffaedfe0c000001")
        check_binary(arm, "darwin-arm64")
        with self.assertRaises(ValueError):
            check_binary(intel, "darwin-arm64")

    def test_incomplete_set_does_not_get_checksums(self):
        from skill_release import checksums
        with tempfile.TemporaryDirectory() as output:
            with self.assertRaises(ValueError):
                checksums(Path(output))
            self.assertFalse((Path(output) / "SHA256SUMS").exists())


if __name__ == "__main__":
    unittest.main()
