"""One real installed-host author admission check with isolated synthetic inputs."""
import argparse
from contextlib import suppress
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
from types import SimpleNamespace
from installed import BOT, PKG, api, binary_setup, port, sha

p=argparse.ArgumentParser(description=__doc__)
p.add_argument("launcher", type=Path)
p.add_argument("author", type=Path)
a=p.parse_args()
with tempfile.TemporaryDirectory(prefix="wecode-w259-fd-") as directory:
    root=Path(directory).resolve()
    (root/"home").mkdir(mode=0o700)
    env={k:os.environ[k] for k in ("PATH","LANG") if k in os.environ}
    env.update(HOME=str(root/"home"),TMPDIR="/tmp",PYTHONDONTWRITEBYTECODE="1",TERM="xterm-256color")
    # No model or channel server is needed; this test cannot start a Bot.
    app, profile, _, seal, base = binary_setup(root,a.author,a.launcher,SimpleNamespace(server_port=port()),port(),env)
    settings,=[path for path in root.rglob("settings.json") if json.loads(path.read_bytes()).get("bot_id")==BOT]
    name=settings.parent/"name.json"
    with (root/"host.log").open("wb") as output:
        host=subprocess.Popen([a.launcher,"serve","--profile",profile],env=env,stdout=output,stderr=output)
        try:
            for _ in range(160):
                assert host.poll() is None
                try:
                    api(base,"/api/health")
                    break
                except OSError:
                    time.sleep(.08)
            else: raise AssertionError("isolated App did not start")
            panel=f"/api/instances/local/plugin-management/{PKG}"
            api(base,"/api/tasks",{"instance":"local","task":"settings-fd"})
            def command(action, invocation, **extra):
                return api(base,"/api/tasks/local/settings-fd/commands", {
                    "id": invocation,"name":action["name"],"input":{**action["input"],**extra}})
            row,=api(base,panel)["rows"]
            key=row["key"]
            action,=[value for value in row["actions"] if value["id"]=="rename"]
            before=(sha(settings),sha(name))
            settings.chmod(0o640)
            unavailable,=api(base,panel)["rows"]
            assert unavailable["status"]=="状态暂不可用" and not unavailable["actions"]
            refuse=command(action,"refuse-permission",name="DO NOT CHANGE")
            assert refuse["status"]=="failed" and (sha(settings),sha(name))==before
            assert not (settings.parent/"desired.json").exists()
            settings.chmod(0o600)
            restored,=api(base,panel)["rows"]
            assert restored["key"]==key
            selected,=[value for value in restored["actions"] if value["id"]=="rename"]
            ok=command(selected,"restored-private",name="已验证的合成当前连接")
            assert ok["status"]=="succeeded"
            assert sha(settings)==before[0] and json.loads(name.read_bytes())=="已验证的合成当前连接"
            print(json.dumps({"installedAppSha256":sha(app),"fixtureAuthorSha256":sha(a.author),"installedSeal":seal,
                "ordinaryPanelDidNotOfferActionFor0640":True,
                "originalManagedRenameRefusedOn0640":True,"settingsAndNameUnchangedOnRefusal":True,
                "0600RestoredSamePairingWithoutReconfirmation":True,
                "ordinaryRenameSucceededAfterRestore":True,"modelOrBotStarted":False},
                ensure_ascii=False,indent=2))
        finally:
            settings.chmod(0o600)
            try:
                stop=subprocess.run([a.launcher,"stop","--profile",profile],env=env,capture_output=True,timeout=12)
                assert stop.returncode==0, "isolated stop failed"
                assert host.wait(timeout=15)==0
            finally:
                if host.poll() is None:
                    with suppress(OSError):
                        host.terminate()
                    host.wait(timeout=5)
