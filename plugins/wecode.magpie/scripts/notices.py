"""Collect upstream license/notice texts from the target's resolved Cargo packages."""
from pathlib import Path

PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")
def render(packages, own_name):
    chunks = []
    for pkg in sorted(packages, key=lambda p: (p["name"],p["version"])):
        if pkg["name"] == own_name:
            continue
        if not str(pkg.get("source", "")).startswith("registry+"):
            raise ValueError("unexpected non-registry dependency in distribution")
        root = Path(pkg["manifest_path"]).parent
        files = sorted(f for f in root.iterdir() if f.is_file() and not f.is_symlink() and f.name.upper().startswith(PREFIXES))
        if not files:
            raise ValueError("missing upstream notices: "+pkg["name"])
        chunks.append(f"{pkg['name']} {pkg['version']} ({pkg.get('license') or 'see license files'})")
        chunks.extend(f"--- {f.name} ---\n"+f.read_text(encoding="utf-8") for f in files)
    return "\n\n".join(chunks)+"\n"
