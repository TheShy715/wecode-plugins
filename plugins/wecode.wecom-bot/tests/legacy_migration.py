"""Cross-version migration of an actual single-bot ledger, not a hand-made SQLite fixture.
Use fixture-feature binaries from the pinned old source (b79b150) and reviewed candidate.
Linux/macOS (requires POSIX process suspension). Both sockets are local synthetic peers. The host is a fixed A2A peer, not an installed App.
Usage: python3 -B tests/legacy_migration.py /path/to/old-bot /path/to/current-bot
"""
import argparse
import asyncio
from contextlib import closing
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import tempfile
import threading

from installed import row_target
from installed import BOT, DUMMY, MEMBER, Synthetic, dumped, sha
from notifications import Host

PACKAGE = "wecode.wecom-bot"
TEXT = "Verify the legacy inventory entry"


def provider(service):
    return {"package": PACKAGE, "service": service, "api_major": 1,
            "artifact": "local-migration-fixture", "process_generation": "migration-test"}


def env(state):
    return {**os.environ, "HOME": str(state.parent), "WECODE_PLUGIN_DATA_DIR": str(state)}


def call(exe, state, op, **fields):
    method, arguments = "wecom_bot_manage", {"operation": op, **fields}
    if op == "panel":
        method, arguments = "management.list", {}
    elif op == "confirm_current":
        method, arguments = "command.run", {"package": PACKAGE, "command": "wecom-bot.manage", "input": arguments}
    req = {"version": 1, "message": {"kind": "call", "request": {
        "address": {"provider": provider("wecom.bot.management"), "call": {"invocation": op}},
        "method": method, "arguments": arguments}}}
    reply = subprocess.run([exe], input=dumped(req) + "\n", text=True,
                           env=env(state), capture_output=True, check=True, timeout=5)
    assert DUMMY not in reply.stdout + reply.stderr
    result = json.loads(reply.stdout)["message"]
    assert result["address"] == req["message"]["request"]["address"]
    return result["outcome"]


async def background(exe, version, state, port):
    proc = await asyncio.create_subprocess_exec(
        exe, "--wecode-background", f"http://127.0.0.1:{port}", env=env(state),
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
    p = provider("wecode.wecom-bot.background")
    init = {"version": 1, "message": {"kind": "initialize", "provider": p, "package_version": version}}
    proc.stdin.write((dumped(init) + "\n").encode())
    await proc.stdin.drain()
    ready = json.loads(await asyncio.wait_for(proc.stdout.readline(), 5))
    assert ready["message"] == {"kind": "ready", "provider": p, "package_version": version}
    return proc


async def end(proc):
    proc.stdin.close()
    await asyncio.wait_for(proc.wait(), 8)
    assert proc.returncode == 0


def confirm_legacy(exe, state, row):
    if row.get("management_confirmation_required"):
        view = call(exe, state, "panel")["value"]
        pending, = [r for r in view["rows"] if "confirm_current" in r["actions"]
                    and r["key"].startswith(row["bot_key"] + ".")]
        assert call(exe, state, "confirm_current", connection_ref=pending["key"])["status"] == "succeeded"
        row, = [r for r in call(exe, state, "list")["value"]["bots"]
                if r["bot_key"] == row["bot_key"]]
    return row


def ledger(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        return {t: conn.execute(f"SELECT * FROM {t} ORDER BY rowid").fetchall()
                for t in ("bot_scopes", "bot_inbox", "bot_delivery", "bot_authorities")}


async def exercise(old, current, current_version, state):
    host = Host()
    host.state = "COMPLETED"
    thread = threading.Thread(target=host.serve_forever, daemon=True)
    thread.start()
    peer = Synthetic()
    server = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    ws = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
    settings = state / "settings.json"
    settings.write_text(dumped({"version": 1, "bot_id": BOT, "secret": DUMMY,
                                "private_user": MEMBER, "fixture_peer": ws}))
    settings.chmod(0o600)
    db = state / "events.sqlite"
    proc = contender = None
    try:
        assert call(old, state, "start")["value"]["start_requested"]
        proc = await background(old, "0.1.2", state, host.port)
        await peer.wait(lambda: peer.auths == 1, "legacy subscription")
        await peer.emit("old-event", TEXT)
        assert "archive-73" in (await peer.result("old-event"))["stream"]["content"]
        await peer.wait(lambda: any(row[1:] == ("final", "confirmed")
                                    for row in ledger(db)["bot_delivery"]), "legacy ACK persisted")
        original = ledger(db)
        assert len(original["bot_inbox"]) == len(original["bot_scopes"]) == 1
        assert len(original["bot_delivery"]) >= 1 and host.sends == 1
        expected_ref = [{"name": "私聊", "mode": "a2a", "threadId": host.ctx, "runId": "opaque-task-73"}]
        def row():
            rows = call(current, state, "list")["value"]["bots"]
            assert len(rows) == 1 and rows[0]["sessions"] == expected_ref
            return rows[0]
        connection = confirm_legacy(current, state, row())
        bot = connection["bot_key"]
        assert connection["start_requested"]
        # Current author must not take the incumbent runner's lease.
        assert call(current, state, "rename", **row_target(connection, "rename"), name="同一台机器人")["status"] == "failed"
        assert settings.is_file() and not (state / "legacy-settings.json").exists()
        await end(proc)
        proc = None
        await peer.wait(lambda: not peer.clients, "old socket closed")
        before = sha(db)
        db_size = db.stat().st_size
        settings_hash = sha(settings)
        assert row()["start_requested"] and call(current, state, "rename", **row_target(connection, "rename"),
                                                  name="同一台机器人")["status"] == "succeeded"
        assert not settings.exists() and sha(state / "legacy-settings.json") == settings_hash
        assert row()["bot_key"] == bot and row()["name"] == "同一台机器人" and row()["start_requested"]
        migrated_hash = sha(db)
        assert before == migrated_hash and original == ledger(db) and host.sends == 1
        # The retired binary cannot treat another bot's shared lease as authorization to start.
        denied = call(old, state, "start")
        assert denied["status"] == "failed" and denied["code"] == "setup_required"
        assert not call(old, state, "status")["value"]["configured"] and row()["start_requested"]

        proc = await background(current, current_version, state, host.port)
        await peer.wait(lambda: peer.auths == 2, "current subscription")
        # Pause only this synthetic incumbent: its subscription and actual kernel
        # lease remain live. The contender must reconcile without revoking either.
        proc.send_signal(signal.SIGSTOP)
        contender = await background(current, current_version, state, host.port)
        desired, marker = state / "desired.json", state / "background.enabled"
        revision = desired.read_bytes()
        for _ in range(2):
            marker.unlink(missing_ok=True)
            await peer.wait(lambda: marker.is_file() or not desired.exists(),
                            "contender reconciled the aggregate lease", 5)
            assert desired.is_file() and marker.is_file(), "contender revoked incumbent intent"
            assert desired.read_bytes() == revision
        assert peer.auths == 2
        proc.send_signal(signal.SIGCONT)
        await end(proc)  # graceful EOF; operator never requested a Stop
        proc, contender = contender, None
        await peer.wait(lambda: peer.auths == 3, "successor acquired departed runner lease", 5)
        assert desired.read_bytes() == revision and row()["start_requested"]
        gets = host.gets
        await peer.emit("old-event", TEXT, req="req-duplicate")
        await peer.wait(lambda: host.gets > gets, "duplicate read original task")
        assert host.sends == 1 and not peer.posts.get("req-duplicate") and ledger(db) == original
        # Complete a user-visible positive control *after* the observed duplicate lookup.
        await peer.emit("lookup", "/status")
        assert "archive-73" in (await peer.result("lookup"))["stream"]["content"]
        assert host.sends == 1 and not peer.posts.get("req-duplicate") and peer.error is None
        await end(proc)
        proc = None
        assert call(current, state, "stop", **row_target(connection, "stop"))["value"]["start_requested"] is False
        assert not (state / "background.enabled").exists() and row()["sessions"] == expected_ref
        return {"oldBinarySha256": sha(old), "candidateBinarySha256": sha(current),
                "oldVersion": "0.1.2", "candidateVersion": current_version, "oldCommit": "b79b150bbe555aab8c7f88cb3cc639b338b59e43",
                "originalDatabaseBytes": db_size, "originalDatabaseSha256": before,
                "migratedDatabaseSha256BeforeStart": migrated_hash,
                "originalEventKey": original["bot_inbox"][0][0], "originalTask": expected_ref[0]["runId"],
                "rowsPreservedBeforeAndAfterReplay": {t: len(rows) for t, rows in original.items()},
                "originalSessionAndTaskVisibleAfterMigration": True, "settingsPreserved": True,
                "liveOldRunnerPreventedMigration": True, "rollbackStartRefusal": denied["code"],
                "contenderReconciliations": 2, "revisionSurvivedHandoff": True,
                "positiveStatusReply": True, "websocketSubscriptions": peer.auths, "originalHostSubmissions": host.sends,
                "duplicateHostSubmissions": host.sends - 1, "duplicateFinalDeliveries": len(peer.posts.get("req-duplicate", [])),
                "finalStopReleasedLease": True}
    finally:
        for child in (proc, contender):
            if child is None or child.returncode is not None:
                continue
            child.send_signal(signal.SIGCONT)
            child.stdin.close()
            try:
                await asyncio.wait_for(child.wait(), 5)
            except asyncio.TimeoutError:
                child.kill()
                await child.wait()
        server.close()
        await server.wait_closed()
        for client in list(peer.clients): client.close()
        host.shutdown()
        host.server_close()
        thread.join(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("current", type=Path)
    parser.add_argument("--current-version", default="0.1.10")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wecode-migration-") as parent:
        state = Path(parent) / "state"
        state.mkdir(mode=0o700)
        print(json.dumps(asyncio.run(exercise(args.old.resolve(), args.current.resolve(),
                                               args.current_version, state)), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
