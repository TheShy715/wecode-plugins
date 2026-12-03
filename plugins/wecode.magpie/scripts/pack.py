#!/usr/bin/env python3
"""Build a local native candidate; stage the executable and explicit package resources."""
import argparse
import hashlib
import json
import os
import shutil
import stat
import subprocess
import tempfile
import zipfile
from pathlib import Path

from notices import render

ROOT = Path(__file__).resolve().parents[1]


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for b in iter(lambda: f.read(131072), b""):
            h.update(b)
    return h.hexdigest()


def stage(out):
    triple = next(s.split(": ", 1)[1] for s in subprocess.check_output(["rustc", "-vV"], text=True).splitlines() if s.startswith("host: "))
    # Cargo may also set a default in .cargo/config; pass the target explicitly.
    cargo = ["cargo", "build", "--locked", "--release", "--target", triple, "--message-format=json-render-diagnostics"]
    binary = None
    with subprocess.Popen(cargo, cwd=ROOT, stdout=subprocess.PIPE, text=True) as proc:
        for line in proc.stdout:
            msg = json.loads(line)
            if msg.get("reason") == "compiler-artifact" and msg["target"]["name"] == "wecode-magpie" and msg.get("executable"):
                binary = Path(msg["executable"])
        if proc.wait():
            raise SystemExit("cargo build failed")
    if not binary or not binary.is_file():
        raise SystemExit("expected native binary not found")
    resources = ROOT / "package"
    manifest = json.loads((resources / "plugin.json").read_bytes())
    packages = json.loads(subprocess.check_output(
        ["cargo","metadata","--locked","--filter-platform",triple,"--format-version=1"],cwd=ROOT))["packages"]
    own = next(p for p in packages if Path(p["manifest_path"]).resolve() == ROOT / "Cargo.toml")
    if manifest["version"] != own["version"]:
        raise SystemExit("package version mismatch")
    manifest["entry"] = binary.name
    name = f'{manifest["id"]}-{manifest["version"]}-{triple}'
    out.mkdir(parents=True, exist_ok=True)
    target = out / name
    if target.exists() or target.is_symlink():
        raise SystemExit(f"candidate already exists; choose a new staging directory: {target}")
    # Rename only a complete candidate. No install/library/config writes here.
    with tempfile.TemporaryDirectory(dir=out, prefix=".stage-") as td:
        tmp = Path(td)
        folder = tmp / "package"
        folder.mkdir()
        entry = folder / manifest["entry"]
        shutil.copyfile(binary, entry)
        entry.chmod(0o755)
        (folder / "THIRD-PARTY-NOTICES.txt").write_bytes(render(packages,own["name"]).encode())
        (folder / "plugin.json").write_bytes((json.dumps(manifest, indent=2)+"\n").encode())
        shutil.copyfile(resources / "provider-discovery.json", folder / "provider-discovery.json")
        archive = tmp / (name + ".zip")
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as z:
            for path in sorted(folder.iterdir()):
                info = zipfile.ZipInfo(path.name, date_time=(1980, 1, 1, 0, 0, 0))
                info.create_system = 3
                info.external_attr = (stat.S_IFREG | (0o755 if path == entry else 0o644)) << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                z.writestr(info, path.read_bytes())
        (tmp / "SHA256SUMS").write_text(f"{digest(archive)}  {archive.name}\n",encoding="ascii")
        # Keep the package root separate from the distribution checksum and archive.
        staged = tmp / name
        staged.mkdir()
        for asset in (folder, archive, tmp/"SHA256SUMS"):
            os.rename(asset, staged/asset.name)
        staged.rename(target)
    return target


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    print(stage(parser.parse_args().out.resolve())/"package")
