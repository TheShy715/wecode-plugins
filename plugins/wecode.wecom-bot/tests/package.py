"""Verify a native non-fixture candidate without opening a network connection."""
import hashlib
import json
import stat
import subprocess
import sys
import zipfile
from pathlib import Path

package = Path(sys.argv[1]).resolve(strict=True)
release = package.parent
checksum, archive_name = (release / "SHA256SUMS").read_text().split()
archive = release / archive_name
with archive.open("rb") as source:
    assert hashlib.file_digest(source, "sha256").hexdigest() == checksum
manifest = json.loads((package / "plugin.json").read_bytes())
entry = manifest["entry"]
assert manifest["id"] == "wecode.wecom-bot"
assert set(manifest["host_requires"]) == {
    "background.service.v1", "a2a.tool-scope.v1", "channel.workspace.v1",
    "channel.tool-conversation.v1", "channel.operator-delivery.v1",
    "ui.management-confirmation.v1",
}
expected = {entry, "plugin.json", "commands.json", "command-forms.json", "chat-tools.json",
            "management-panel.json", "local-web-setup.json", "channel-workspace-setup.json",
            "local-setup-actions.json", "local-terminal-setup-actions.json",
            "THIRD-PARTY-NOTICES.txt"}
with zipfile.ZipFile(archive) as packed:
    assert len(packed.infolist()) == len(expected)
    assert set(packed.namelist()) == expected
    for info in packed.infolist():
        permissions = info.external_attr >> 16
        assert stat.S_ISREG(permissions)
        assert stat.S_IMODE(permissions) == (0o755 if info.filename == entry else 0o644)
        assert packed.read(info) == (package / info.filename).read_bytes()
panel = json.loads((package / "management-panel.json").read_bytes())
commands = json.loads((package / "commands.json").read_bytes())["commands"]
assert panel["format"] == 1 and any(
    command["name"] == panel["command"] and command["service"] == panel["service"]
    for command in commands
)
assert panel["key_field"] == "connection_ref"
assert [action["id"] for action in panel["actions"]] == [
    "confirm_current", "start", "stop", "rename", "unbind", "replace_credentials",
]
rebind = next(a for a in panel["actions"] if a["id"] == "replace_credentials")
assert rebind["confirm"].strip() and "field" not in rebind
assert next(a for a in panel["actions"] if a["id"] == "unbind")["confirm"].strip()
assert json.loads((package / "local-web-setup.json").read_bytes()) == {"format": 1}
selected_setup = {"format": 1, "actions": ["replace_credentials"]}
assert json.loads((package / "local-setup-actions.json").read_bytes()) == selected_setup
assert json.loads((package / "local-terminal-setup-actions.json").read_bytes()) == selected_setup
assert json.loads((package / "channel-workspace-setup.json").read_bytes()) == {
    "format": 1, "lock": "catalogue.lock",
}
assert "tokio-tungstenite" in (package / "THIRD-PARTY-NOTICES.txt").read_text(encoding="utf-8")
fixture = subprocess.run(
    [str(package / entry), "serve-fixture", "--state", "/unused", "--peer", "127.0.0.1:1"],
    capture_output=True,
    text=True,
    timeout=3,
    check=False,
)
assert fixture.returncode == 1 and "wecode plugins setup" in fixture.stderr
print(f"{archive.name}: package bytes, SHA-256, permissions and absent fixture route verified")
