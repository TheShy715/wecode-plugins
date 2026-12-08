"""Stage the same catalog and a public kit for the unpublished native author."""
import re
import shutil
import tomllib
from pathlib import Path


SDK = "wecode-native-invoke-contract"
SDK_DIR = "native-invoke-contract"
SDK_FILES = ("Cargo.toml", "src/lib.rs", "src/framing.rs")


def copy_regular(source, dest):
    if source.is_symlink() or not source.is_file():
        raise ValueError(f"expected regular build input: {source.name}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)


def stage_source(root, kit, directory):
    """Keep the registry lock exactly as it is for the process build."""
    crate = directory / "native"
    sdk = kit / "crates" / SDK_DIR
    copy_regular(root / "src/catalog.rs", directory / "src/catalog.rs")
    copy_regular(root / "native/Cargo.toml", crate / "Cargo.toml")
    copy_regular(root / "native/src/lib.rs", crate / "src/lib.rs")
    for name in SDK_FILES:
        copy_regular(sdk / name, crate / SDK_DIR / name)

    old = tomllib.loads((root / "Cargo.toml").read_text())
    native = tomllib.loads((crate / "Cargo.toml").read_text())
    published = tomllib.loads((crate / SDK_DIR / "Cargo.toml").read_text())
    package = published.get("package", {})
    if set(published) != {"package"} or package != {
        "name": SDK, "version": "0.1.0", "edition": "2024", "publish": False, "build": False
    }:
        raise ValueError("use the published, dependency-free native invocation Rust kit")
    # Candidate adds SDK types and the time driver already in the locked
    # resolver closure. Do not silently pull a second registry graph.
    actual = native["dependencies"].copy()
    if actual.pop(SDK) != {"path": SDK_DIR}:
        raise ValueError("invalid SDK dependency")
    features = actual["tokio"]["features"]
    if features.count("time") != 1:
        raise ValueError("expected one Tokio time driver")
    features.remove("time")
    if actual != old["dependencies"]:
        raise ValueError("native catalog must share the old locked registry dependencies")

    lock = (root / "Cargo.lock").read_text()
    local = [pkg for pkg in tomllib.loads(lock)["package"] if "source" not in pkg]
    [process] = local
    if (process["name"], process["version"]) != (old["package"]["name"], old["package"]["version"]):
        raise ValueError("the old lock must have exactly its own local package")
    version = native["package"]["version"]
    name = native["package"]["name"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version) or name != "wecode-magpie-native":
        raise ValueError("choose a separate version for the native candidate")
    if version == process["version"]:
        raise ValueError("do not reuse the published process package version")
    deps = "\n".join(f' "{dep}",' for dep in sorted([*process["dependencies"], SDK]))
    entry = (f'[[package]]\nname = "{name}"\nversion = "{version}"\ndependencies = [\n{deps}\n]\n\n'
             f'[[package]]\nname = "{SDK}"\nversion = "{package["version"]}"\n')
    blocks = lock.split("[[package]]")
    selected = [i for i, block in enumerate(blocks) if block.startswith(f'\nname = "{process["name"]}"\n')]
    [position] = selected
    blocks[position] = entry.removeprefix("[[package]]") + "\n"
    (crate / "Cargo.lock").write_text("[[package]]".join(blocks))
    return crate, name, version
