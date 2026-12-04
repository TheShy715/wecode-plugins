"""Publisher-side contract checks. No network or author code is executed."""
import copy
import hashlib
import io
import json
import unittest
import zipfile

from scripts import check_catalog as check


class BytesOpener:
    def __init__(self, data):
        self.data = data

    def open(self, url, timeout):
        return io.BytesIO(self.data)


class Catalog(unittest.TestCase):
    def setUp(self):
        self.entry = {
            "id": "example.source", "name": "Source", "description": "A directory.",
            "aliases": ["source"], "version": "0.1.1", "category": "model-provider",
            "requires": ["model-provider.catalog.v1"], "assets": [{
                "os": "macos", "arch": "aarch64", "url": check.REPO +
                "/releases/download/example.source-v0.1.1/source.zip",
                "size": 42, "sha256": "1" * 64,
            }],
        }
        self.catalog = {"format": 1, "plugins": [self.entry]}

    def test_opaque_host_contract_and_new_package(self):
        p = copy.deepcopy(self.entry)
        p.update(id="example.format", name="Formatter", category="tool", aliases=["fmt"],
                 requires=["future.format.v2"])
        p["assets"][0]["url"] = p["assets"][0]["url"].replace("example.source", p["id"])
        self.catalog["plugins"].append(p)
        self.assertEqual(len(check.validate(self.catalog)), 2)

    def test_invalid_format_and_identifier_collisions(self):
        for version in (True, 2):
            with self.subTest(version=version), self.assertRaises(check.CatalogError):
                check.validate(dict(self.catalog, format=version))
        for alias in (self.entry["id"], self.entry["aliases"][0]):
            self.entry["aliases"].append(alias)
            with self.subTest(alias=alias), self.assertRaises(check.CatalogError):
                check.validate(self.catalog)
            self.entry["aliases"].pop()
        self.catalog["plugins"].append(copy.deepcopy(self.entry))
        with self.assertRaises(check.CatalogError):
            check.validate(self.catalog)

    def test_release_coordinates(self):
        a = self.entry["assets"][0]
        inputs = (("size", 0), ("size", True), ("size", check.ARCHIVE_LIMIT + 1),
                  ("sha256", "not-a-digest"), ("url", a["url"].replace("github.com", "example.org")),
                  ("url", a["url"].replace("-v0.1.1/", "-v0.1.0/")), ("url", a["url"] + "?token=x"))
        for field, invalid in inputs:
            with self.subTest(field=field, invalid=invalid), self.assertRaises(check.CatalogError):
                check.validate({"format": 1, "plugins": [dict(self.entry,
                               assets=[dict(a, **{field: invalid})])]})
        self.entry["assets"].append(dict(a))
        with self.assertRaises(check.CatalogError):
            check.validate(self.catalog)

    def test_host_contracts_and_pinned_archive_agree_without_inferring_optional_ui(self):
        p = dict(self.entry, category="command", requires=["ui.command-forms.v2"])
        m = {"provides": [], "host_requires": list(p["requires"])}
        check.verify_requirements(p, m)
        check.verify_requirements(dict(p, requires=[]), {"provides":[]})  # optional presentation
        for wrong, manifest in (
            (dict(p, requires=[]), m), (p, {"provides":[]}),
            (p, dict(m, host_requires=["ui.command-forms.v2"] * 2)),
            (self.entry, {"provides":[]}), (self.entry, {"provides":[
                {"name":"model.provider." + self.entry["id"],"api_major":True}]}),
        ):
            with self.subTest(wrong=wrong, manifest=manifest), self.assertRaises(check.CatalogError):
                check.verify_requirements(wrong, manifest)
        catalog = {"format":1,"plugins":[p]}
        self.assertEqual(check.validate(catalog, {"ui.command-forms.v2"}), [p])
        with self.assertRaisesRegex(check.CatalogError, "unavailable on selected host"):
            check.validate(catalog, {"ui.command-forms.v1"})

    def test_legacy_pin_requires_legacy_readable_manifest_shape(self):
        service = {"name":"model.provider."+self.entry["id"],"api_major":1}
        for values in ([],["model-provider.catalog.v1"]):
            with self.subTest(values=values), self.assertRaisesRegex(check.CatalogError, "omit host_requires"):
                check.verify_requirements(self.entry, {"provides":[service],"host_requires":values})
        check.verify_requirements(self.entry, {"provides":[service]})

    def test_identity_from_real_archive_bytes(self):
        with io.BytesIO() as raw:
            with zipfile.ZipFile(raw, "w") as z:
                z.writestr("plugin.json", json.dumps({"id": self.entry["id"],
                                                     "version": self.entry["version"],
                        "provides": [{"name":"model.provider." + self.entry["id"], "api_major":1}]}))
            data = raw.getvalue()
        a = dict(self.entry["assets"][0], size=len(data), sha256=hashlib.sha256(data).hexdigest())
        check.verify_download(self.entry, a, BytesOpener(data))
        for name, entry, payload in (
            ("short", self.entry, data[:-1]), ("long", self.entry, data + b" "),
            ("changed", self.entry, b"x" + data[1:]),
            ("mislabeled", dict(self.entry, version="9.0.1"), data),
        ):
            with self.subTest(name=name), self.assertRaises(check.CatalogError):
                check.verify_download(entry, a, BytesOpener(payload))


if __name__ == "__main__":
    unittest.main()
