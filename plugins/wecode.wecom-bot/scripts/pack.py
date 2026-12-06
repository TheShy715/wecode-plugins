#!/usr/bin/env python3
"""Package a native, locked candidate without installing or publishing it."""
import argparse
import hashlib
import json
import runpy
import shutil
import stat
import subprocess
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RENDER_NOTICES = runpy.run_path(
    str(ROOT.parent / "wecode.magpie/scripts/notices.py")
)["render"]
OWN = "wecode-wecom-bot"


def cargo(*args):
    return subprocess.check_output(["cargo", *args], cwd=ROOT, text=True)


def build(out):
    triple = next(line.removeprefix("host: ") for line in
                  subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                  if line.startswith("host: "))
    events = cargo("build", "--release", "--locked", "--target", triple,
                   "--message-format=json-render-diagnostics")
    binaries = [Path(item["executable"]) for item in map(json.loads, events.splitlines())
                if item.get("executable") and item.get("target", {}).get("name") == OWN]
    if len(binaries) != 1 or not binaries[0].is_file():
        raise ValueError("the native executable was not identified")
    binary = binaries[0]
    resources = ROOT / "package"
    manifest = json.loads((resources / "plugin.json").read_bytes())
    metadata = json.loads(cargo("metadata", "--locked", "--filter-platform", triple,
                                "--format-version=1"))
    own = next(p for p in metadata["packages"]
               if Path(p["manifest_path"]).resolve() == ROOT / "Cargo.toml")
    if own["version"] != manifest["version"]:
        raise ValueError("manifest version differs from Cargo")
    manifest["entry"] = binary.name
    stem = f'{manifest["id"]}-{manifest["version"]}-{triple}'
    out.mkdir(parents=True, exist_ok=True)
    candidate = out / stem
    if candidate.exists() or candidate.is_symlink():
        raise ValueError("candidate path already exists")
    with tempfile.TemporaryDirectory(prefix=".stage-", dir=out) as tmp:
        root = Path(tmp) / stem
        package = root / "package"
        package.mkdir(parents=True)
        entry = package / binary.name
        shutil.copyfile(binary, entry)
        entry.chmod(0o755)
        (package / "plugin.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        for name in ("commands.json", "command-forms.json", "chat-tools.json", "management-panel.json",
                     "local-web-setup.json", "channel-workspace-setup.json", "local-setup-actions.json",
                     "local-terminal-setup-actions.json"):
            shutil.copyfile(resources / name, package / name)
        (package / "THIRD-PARTY-NOTICES.txt").write_text(
            RENDER_NOTICES(metadata["packages"], OWN), encoding="utf-8")
        archive = root / (stem + ".zip")
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as zip_out:
            for path in sorted(package.iterdir()):
                info = zipfile.ZipInfo(path.name)
                info.create_system = 3
                info.external_attr = (stat.S_IFREG | (0o755 if path == entry else 0o644)) << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                with path.open("rb") as data, zip_out.open(info, "w") as target:
                    shutil.copyfileobj(data, target)
        with archive.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        (root / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n", encoding="ascii")
        root.rename(candidate)
    return candidate / "package"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    print(build(parser.parse_args().out.resolve()))
