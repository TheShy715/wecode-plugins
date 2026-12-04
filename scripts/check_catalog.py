"""Check the official distribution index, optionally against the public release bytes."""

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

REPO = "https://github.com/TheShy715/wecode-plugins"
ROOT = Path(__file__).resolve().parents[1]
CATALOG_LIMIT = 1024 * 1024
ARCHIVE_LIMIT = 64 * 1024 * 1024
IDENTIFIER = r"[a-z0-9][a-z0-9._-]{0,127}"
VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"


class CatalogError(ValueError):
    pass


def require(ok, message):
    if not ok:
        raise CatalogError(message)


def unique_pairs(pairs):
    out = {}
    for k, v in pairs:
        require(k not in out, f"duplicate JSON key: {k!r}")
        out[k] = v
    return out


def object_fields(obj, keys):
    require(isinstance(obj, dict) and obj.keys() == set(keys.split()),
            f"expected exactly these fields: {keys}")


def identifier(value):
    require(isinstance(value, str) and re.fullmatch(IDENTIFIER, value), "invalid identifier")
    return value


def validate(data, supported=None):
    object_fields(data, "format plugins")
    require(type(data["format"]) is int and data["format"] == 1, "unsupported catalog format")
    require(isinstance(data["plugins"], list), "plugins must be a list")
    names = set()
    for p in data["plugins"]:
        object_fields(p, "id name description category aliases version requires assets")
        pkg = identifier(p["id"])
        for key in ("name", "description"):
            value = p[key]
            require(isinstance(value, str) and value.strip() and value.isprintable(),
                    f"{pkg}: invalid {key}")
        identifier(p["category"])
        require(isinstance(p["version"], str) and re.fullmatch(VERSION, p["version"]),
                f"{pkg}: expected a stable x.y.z release")
        require(isinstance(p["aliases"], list) and isinstance(p["requires"], list),
                f"{pkg}: aliases and requires must be lists")
        for name in [pkg, *p["aliases"]]:
            name = identifier(name)
            require(name not in names, f"duplicate ID or alias: {name}")
            names.add(name)
        caps = [identifier(cap) for cap in p["requires"]]
        require(len(caps) <= 64 and len(caps) == len(set(caps)), f"{pkg}: repeated or excessive host contracts")
        if supported is not None:
            missing = sorted(set(caps) - supported)
            require(not missing, f"{pkg}: unavailable on selected host: {missing}")
        require(isinstance(p["assets"], list) and p["assets"], f"{pkg}: no released asset")
        targets, urls = set(), set()
        for a in p["assets"]:
            object_fields(a, "os arch url size sha256")
            target = identifier(a["os"]), identifier(a["arch"])
            require(target not in targets, f"{pkg}: duplicate target {target}")
            targets.add(target)
            prefix = f"{REPO}/releases/download/{pkg}-v{p['version']}/"
            url = a["url"]
            require(isinstance(url, str) and url.startswith(prefix) and
                    re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.zip", url[len(prefix):]),
                    f"{pkg}: expected an exact ZIP in this plugin's official Release")
            require(url not in urls, f"{pkg}: ambiguous target for asset")
            urls.add(url)
            require(type(a["size"]) is int and 0 < a["size"] <= ARCHIVE_LIMIT,
                    f"{pkg}: invalid ZIP byte count")
            require(isinstance(a["sha256"], str) and re.fullmatch(r"[0-9a-f]{64}", a["sha256"]),
                    f"{pkg}: invalid SHA-256")
    return data["plugins"]


class ReleaseRedirect(urllib.request.HTTPRedirectHandler):
    max_redirections = 3

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        dest = urllib.parse.urlsplit(newurl)
        require(dest.scheme == "https" and dest.netloc == "release-assets.githubusercontent.com"
                and not dest.fragment, "unexpected GitHub asset redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def verify_requirements(plugin, manifest):
    # A manifest service is a package-to-package dependency, not a host behavior.
    # Existing provider packages predate host_requires; their own catalog service
    # is still the mandatory baseline and released ZIP bytes need not be changed.
    caps = manifest.get("host_requires", [])
    require(isinstance(caps, list) and len(caps) <= 64, "invalid manifest host_requires")
    required = {identifier(cap) for cap in caps}
    require(len(required) == len(caps), "duplicate manifest host requirement")
    # Legacy format 1 decoders reject the *field*, even when the requirement set would
    # otherwise be compatible. Such a ZIP cannot truthfully advertise a legacy pin.
    require("host_requires" not in manifest or required - {"model-provider.catalog.v1"},
            "omit host_requires when no contract beyond the legacy baseline is essential")
    services = manifest.get("provides", [])
    require(isinstance(services, list), "invalid manifest provides")
    provider = any(isinstance(s, dict) and s.get("name") == "model.provider." + plugin["id"]
                   and type(s.get("api_major")) is int and s["api_major"] == 1 for s in services)
    if provider:
        required.add("model-provider.catalog.v1")
    else:
        require(plugin["category"] != "model-provider" and "model-provider.catalog.v1" not in required,
                "package lacks its own provider catalog service")
    require(set(plugin["requires"]) == required, "catalog and package host requirements differ")


def installed_contracts(host):
    """Ask a host selected by the operator; never execute a program from an index or ZIP."""
    raw = subprocess.run([str(host.resolve(strict=True)), "plugin-kit"], capture_output=True,
                         check=True, timeout=15).stdout
    caps = json.loads(raw, object_pairs_hook=unique_pairs).get("host_contracts")
    require(isinstance(caps, list), "selected host does not report its host contracts")
    return {identifier(cap) for cap in caps}


def verify_download(plugin, asset, opener):
    with opener.open(asset["url"], timeout=30) as response, tempfile.TemporaryFile() as tmp:
        digest = hashlib.sha256()
        remaining = asset["size"]
        while remaining:
            chunk = response.read(min(65536, remaining))
            require(chunk, f"{plugin['id']}: incomplete ZIP")
            remaining -= len(chunk)
            digest.update(chunk)
            tmp.write(chunk)
        require(not response.read(1), f"{plugin['id']}: ZIP larger than declared")
        require(digest.hexdigest() == asset["sha256"], f"{plugin['id']}: ZIP digest mismatch")
        # Verify the advertised identity without extracting or executing an author program.
        with zipfile.ZipFile(tmp) as z:
            entries = [f for f in z.infolist() if f.filename == "plugin.json"]
            require(len(entries) == 1 and entries[0].file_size <= 65536, "invalid root manifest")
            manifest = json.loads(z.read(entries[0]), object_pairs_hook=unique_pairs)
            require(isinstance(manifest, dict) and manifest.get("id") == plugin["id"] and
                    manifest.get("version") == plugin["version"], "release manifest identity mismatch")
            verify_requirements(plugin, manifest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--catalog", type=Path, default=ROOT / "catalog.json")
    parser.add_argument("--host", type=Path, help="optional installed WeCode executable whose actual contracts must suffice")
    parser.add_argument("--check-release", action="store_true",
                        help="read and hash the public GitHub Release ZIPs; never extract/install")
    args = parser.parse_args()
    try:
        with args.catalog.open("rb") as catalog:
            raw = catalog.read(CATALOG_LIMIT + 1)
        require(len(raw) <= CATALOG_LIMIT, "catalog exceeds 1 MiB")
        plugins = validate(json.loads(raw.decode("utf-8"), object_pairs_hook=unique_pairs),
                           installed_contracts(args.host) if args.host else None)
        if args.check_release:
            opener = urllib.request.build_opener(ReleaseRedirect())
            for p in plugins:
                for a in p["assets"]:
                    verify_download(p, a, opener)
                    print(f"{p['id']} {p['version']} {a['os']}/{a['arch']}: {a['size']} bytes, "
                          f"SHA-256 {a['sha256']}")
        print(f"OK: {len(plugins)} plugin(s)")
    except (ValueError, OSError, subprocess.SubprocessError, zipfile.BadZipFile) as e:
        sys.exit(f"catalog check failed: {e}")


if __name__ == "__main__":
    main()
