#!/usr/bin/env python3
"""Build a native StarBridge skill archive from an allowlist of local build outputs."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile

import fetch_runtime
import skill_release

ROOT = Path(__file__).resolve().parents[1]


def host():
    system = platform.system().lower()
    arch = platform.machine().lower()
    return system + "-" + {"amd64": "x86_64", "aarch64": "arm64"}.get(arch, arch)


def package(binaries: Path, runtime: Path, output: Path, target=None) -> Path:
    target = target or host()
    cross = target.startswith("ohos-") or (target == "darwin-arm64" and host() == "darwin-x86_64")
    if target not in skill_release.PLATFORMS or (not cross and target != host()):
        raise ValueError(f"Unsupported build target {target} on {host()}")
    suffix = ".exe" if target.startswith("windows-") else ""
    expected = skill_release.manifest(target)
    record, = json.loads((runtime / "runtime-manifest.json").read_text(encoding="utf-8"))
    for key in ("name", "version", "sha256", "url", "platform"):
        if record[key] != expected[key]:
            raise ValueError(f"Runtime manifest mismatch for {key}")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as stage:
        skill = Path(stage) / "starbridge"
        dist = skill / "bin"
        rt = dist / "runtime"
        rt.mkdir(parents=True)
        for filename in ("SKILL.md", "agents/openai.yaml"):
            source = ROOT / "skills" / "starbridge" / filename
            dest = skill / filename
            dest.parent.mkdir(exist_ok=True)
            shutil.copyfile(source, dest)
        version = skill_release.version()
        for name in ("starbridge", "starbridge-mcp"):
            exe = dist / (name + suffix)
            shutil.copy2(binaries / exe.name, exe)
            if cross:
                with exe.open("rb") as f:
                    skill_release.check_binary(f.read(8192), target)
                continue
            if subprocess.check_output([str(exe), "--version"], text=True, timeout=10).strip() != f"{name} {version}":
                raise ValueError(f"Unexpected binary version for {name}")
        if not cross:
            # Prevent packaging an older CLI with the same version but no setup wizard.
            help_text = subprocess.check_output([str(dist / ("starbridge" + suffix)), "setup", "--help"],
                                                text=True, timeout=10)
            if "--browser" not in help_text:
                raise ValueError("Missing bundled StarBridge setup wizard")
        for filename in ("tailscale" + suffix, "tailscaled" + suffix, "LICENSE"):
            dest = rt / filename
            shutil.copy2(runtime / filename, dest)
            digest = record["license_sha256"] if filename == "LICENSE" else record["file_sha256"][filename]
            if fetch_runtime.sha256(dest) != digest:
                raise ValueError(f"Runtime checksum mismatch for {filename}")
        shutil.copyfile(runtime / "runtime-manifest.json", rt / "runtime-manifest.json")
        name = output / f"starbridge-skill-{version}-{target}"
        fmt = "zip" if suffix else "gztar"
        return Path(shutil.make_archive(str(name), fmt, stage, "starbridge"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--runtime", type=Path, default=ROOT / "state/runtime")
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    parser.add_argument("--target", choices=skill_release.PLATFORMS, help="Native or cross-compiled ARM Mac / OHOS target")
    args = parser.parse_args()
    print(package(args.bin_dir, args.runtime, args.output, args.target))
