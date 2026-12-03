"""Verify the built candidate with an actual installed WeCode package manager."""
import argparse
import json
import shutil
import subprocess
import tempfile
from pathlib import Path


def verify(app, package, previous=None):
    with tempfile.TemporaryDirectory(prefix="wecode-magpie-managed-") as temp:
        root = Path(temp)
        store, db = root / "store", root / "instances.sqlite"

        def cmd(group, action, *args, success=True):
            r = subprocess.run([str(app),group,action,*map(str,args)],capture_output=True,text=True,timeout=20)
            if (r.returncode == 0) != success:
                # Arguments point exclusively at this test's dedicated temporary store.
                raise RuntimeError(f"{group} {action} returned {r.returncode}: {r.stderr[:400]}")
            return json.loads(r.stdout) if r.returncode == 0 else None

        def packages(op, *args, **kw): return cmd("plugin-packages", op, store, *args, **kw)
        def instances(op, *args): return cmd("plugin-instances", op, db, "acceptance", *args)
        def selected():
            return instances("show")["requested"]["selection"]["enabled"]
        def marker(path):
            manifest=json.loads((path/"plugin.json").read_bytes())
            return {"id":manifest["id"],"version":manifest["version"]}
        current = marker(package)
        initial = marker(previous) if previous else current
        assert not previous or current != initial
        packages("init-managed")
        receipt = packages("install", package)
        assert packages("install", package)["sha256"] == receipt["sha256"]
        if previous: packages("install",previous)
        assert all(x["valid"] for x in packages("verify"))
        selection=root/"selection.json"
        selection.write_text(json.dumps({"instance":"acceptance","enabled":[initial],"providers":[]}))
        cmd("plugin-instances","save",db,0,selection,"--store",store)
        rev=1
        assert selected()==[initial]
        # Check an incompatible replacement is rejected and old selection/content survive.
        broken=root/"changed"
        shutil.copytree(package,broken)
        with (broken/json.loads((broken/"plugin.json").read_bytes())["entry"]).open("ab") as f: f.write(b"modified candidate")
        packages("install",broken,success=False)
        assert selected()==[initial] and all(x["valid"] for x in packages("verify"))
        if previous:
            for change in (current,initial,current):
                instances("enable", rev, change["id"],change["version"],"--store",store)
                rev+=1
                assert selected()==[change]
        instances("disable",rev,current["id"],"--store",store);rev+=1
        assert not selected()
        instances("enable",rev,current["id"],current["version"],"--store",store);rev+=1
        assert selected()==[current]
        instances("disable",rev,current["id"],"--store",store)
        assert not selected()
        packages("retire",current["id"],current["version"])
        removed=packages("uninstall",current["id"],current["version"])
        assert removed["stage"]=="removed",removed
        return {"package":current,"installed_sha256":receipt["sha256"],"immutable_conflict":"rejected",
                "previous_version_upgrade_rollback":previous is not None,
                "enable_disable_reenable":True,"uninstall":removed["stage"]}


if __name__ == "__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--wecode-app",required=True,type=Path)
    p.add_argument("--package",required=True,type=Path)
    p.add_argument("--previous",type=Path)
    a=p.parse_args()
    print(json.dumps(verify(a.wecode_app.resolve(),a.package.resolve(),a.previous.resolve() if a.previous else None),indent=2))
