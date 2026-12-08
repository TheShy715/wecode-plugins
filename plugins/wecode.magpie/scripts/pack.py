#!/usr/bin/env python3
"""Build one local Magpie package; never install, upload or publish it."""
import argparse
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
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


def artifact(crate, triple, target, *, native):
    cargo = ["cargo", "build", "--locked", "--release", "--target", triple,
             "--message-format=json-render-diagnostics"]
    found = []
    with subprocess.Popen(cargo, cwd=crate, stdout=subprocess.PIPE, text=True) as proc:
        for line in proc.stdout:
            msg = json.loads(line)
            if msg.get("reason") == "compiler-message" and msg["message"].get("rendered"):
                print(msg["message"]["rendered"], end="", file=sys.stderr)
            if msg.get("reason") != "compiler-artifact" or msg["target"]["name"] != target:
                continue
            if native:
                found.extend(Path(name) for name in msg["filenames"] if name.endswith(".dylib"))
            elif msg.get("executable"):
                found.append(Path(msg["executable"]))
        if proc.wait():
            raise SystemExit("cargo build failed")
    if len(found) != 1 or not found[0].is_file():
        raise SystemExit("expected exactly one author binary")
    return found[0]


def metadata(crate, triple):
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--filter-platform", triple, "--format-version=1"],
        cwd=crate))["packages"]


def stage(out, native_sdk=None):
    triple = next(s.split(": ", 1)[1] for s in subprocess.check_output(
        ["rustc", "-vV"], text=True).splitlines() if s.startswith("host: "))
    resources = ROOT / "package"
    manifest = json.loads((resources / "plugin.json").read_bytes())
    if native_sdk is None:
        binary = artifact(ROOT, triple, "wecode-magpie", native=False)
        packages = metadata(ROOT, triple)
        own = next(p for p in packages if Path(p["manifest_path"]).resolve() == ROOT / "Cargo.toml")
        if manifest["version"] != own["version"]:
            raise SystemExit("package version mismatch")
        manifest["entry"] = binary.name
        return bundle(out, triple, binary, manifest, render(packages, own["name"]))

    if triple != "aarch64-apple-darwin":
        raise SystemExit("the public trusted native invocation host supports this candidate only on macOS arm64")
    from native_candidate import SDK, SDK_DIR, stage_source

    with tempfile.TemporaryDirectory(prefix="magpie-native-source-") as temp:
        crate, own, version = stage_source(ROOT, native_sdk, Path(temp))
        binary = artifact(crate, triple, own.replace("-", "_"), native=True)
        packages = metadata(crate, triple)
        # Only the one explicitly copied, dependency-free public SDK is excluded.
        sdk_manifest = (crate / SDK_DIR / "Cargo.toml").resolve()
        packages = [p for p in packages if not (
            p["name"] == SDK and p["source"] is None
            and Path(p["manifest_path"]).resolve() == sdk_manifest and not p["dependencies"]
        )]
        manifest["version"] = version
        manifest["entry"] = "tool.dylib"
        manifest["host_requires"] = ["tool.trusted-native-invoke.v1", "model-provider.native-local-discovery.v1"]
        return bundle(out, triple, binary, manifest, render(packages, own), notice_name="LICENSE.txt")


def bundle(out, triple, binary, manifest, notices, *, notice_name="THIRD-PARTY-NOTICES.txt"):
    resources = ROOT / "package"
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
        (folder / notice_name).write_bytes(notices.encode())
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
    parser.add_argument("--native-sdk", type=Path, help="installed public plugin-kit directory; builds unpublished native candidate")
    args = parser.parse_args()
    print(stage(args.out.resolve(), args.native_sdk.resolve() if args.native_sdk else None) / "package")
