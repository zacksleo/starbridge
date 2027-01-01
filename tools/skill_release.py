"""Check the contents of every Skill archive before publishing a release."""
from pathlib import Path
import json
import struct
import tarfile
import zipfile

import fetch_runtime

ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = tuple(f"{os}-{arch}" for os in ("windows", "linux", "darwin", "ohos")
                  for arch in ("x86_64", "arm64"))


def version():
    return fetch_runtime.load_toml(ROOT / "Cargo.toml")["workspace"]["package"]["version"]


def archive_name(target):
    suffix = "zip" if target.startswith("windows-") else "tar.gz"
    return f"starbridge-skill-{version()}-{target}.{suffix}"


def manifest(target):
    filename = "manifest.toml" if target == "windows-x86_64" else f"manifest.{target}.toml"
    lock, = fetch_runtime.parse_manifest(ROOT / "vendor" / filename)
    fetch_runtime.validate(lock)
    if lock["platform"] != target:
        raise ValueError(f"Manifest does not match {target}")
    return lock


def check_binary(header, target, runtime=False):
    system, arch = target.split("-")
    arm = arch == "arm64"
    if system == "windows":
        offset, = struct.unpack_from("<I", header, 60)
        magic = b"PE\0\0" + struct.pack("<H", 0xaa64 if arm else 0x8664)
        valid = header.startswith(b"MZ") and header.startswith(magic, offset)
    elif system == "darwin":
        valid = header.startswith(struct.pack("<II", 0xfeedfacf, 0x100000c if arm else 0x1000007))
    else:
        valid = (header.startswith(b"\x7fELF\x02\x01") and
                 struct.unpack_from("<H", header, 18)[0] == (183 if arm else 62))
        if system == "ohos" and not runtime:
            cpu = b"aarch64" if arm else b"x86_64"
            valid = valid and b"/lib/ld-musl-" + cpu + b".so.1\0" in header
    if not valid:
        raise ValueError(f"Unexpected executable format for {target}")


def check_archive(path, target):
    prefix = "starbridge/bin/"
    windows = target.startswith("windows-")
    suffix = ".exe" if windows else ""
    bins = {prefix + name + suffix for name in
            ("starbridge", "starbridge-mcp", "runtime/tailscale", "runtime/tailscaled")}
    record = prefix + "runtime/runtime-manifest.json"
    expected = bins | {"starbridge/SKILL.md", "starbridge/agents/openai.yaml",
                       prefix + "runtime/LICENSE", record}
    with (zipfile.ZipFile(path) if windows else tarfile.open(path, "r:gz")) as bundle:
        if windows:
            items = [entry.filename for entry in bundle.infolist() if not entry.is_dir()]
            read = bundle.open
        else:
            items = []
            for entry in bundle.getmembers():
                if entry.isdir():
                    continue
                if not entry.isfile() or (entry.name in bins and not entry.mode & 0o111):
                    raise ValueError(f"Not a regular file or missing executable bit: {entry.name}")
                items.append(entry.name)
            read = bundle.extractfile
        if sorted(items) != sorted(expected):
            raise ValueError(f"Unexpected contents in {path}")
        with read(record) as f:
            runtime, = json.load(f)
        if runtime["platform"] != target:
            raise ValueError(f"Wrong runtime for {target}")
        for name in bins:
            with read(name) as f:
                check_binary(f.read(8192), target, "/runtime/" in name)


def checksums(folder):
    packages = {archive_name(target): target for target in PLATFORMS}
    if {p.name for p in folder.iterdir()} != packages.keys():
        raise ValueError("Expected exactly these release assets: " + ", ".join(packages))
    lines = []
    for name, target in sorted(packages.items()):
        path = folder / name
        check_archive(path, target)
        lines.append(f"{fetch_runtime.sha256(path)}  {name}\n")
    (folder / "SHA256SUMS").write_text("".join(lines), encoding="ascii")


if __name__ == "__main__":
    checksums(ROOT / "dist/release")
