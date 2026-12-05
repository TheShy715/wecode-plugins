#!/usr/bin/env python3
"""Real installed ordinary /file on WeCode + managed fixture author, no external access."""
import argparse
import asyncio
from contextlib import closing
import hashlib
import http.server
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from installed import confirm_seeded_connections, management_input
from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, sha, write
from native_panel import Tui, label, open_plugins
from ordinary_owner import FixedModel, QUERY
from owner_workspace_ui import accepted, choose, close_private_windows

CASES = ("confirmed", "upload-rejected", "no-reference", "media-rejected", "media-unconfirmed", "old-socket")


class Peer(Synthetic):
    def __init__(self):
        super().__init__()
        self.arm = None
        self.upload_acks = []

    async def send(self, writer, obj, opcode=1):
        if opcode != 1 or not isinstance(obj, dict):
            return await super().send(writer, obj, opcode)
        req = obj.get("headers", {}).get("req_id", "")
        if req.startswith("aibot_upload_media_"):
            stage = req.split("-", 1)[0].removeprefix("aibot_upload_media_")
            self.upload_acks.append(stage)
            if stage == "finish" and self.arm == "upload-rejected":
                obj = {**obj, "errcode": 40001, "body": None}
            if stage == "finish" and self.arm == "no-reference":
                obj = {**obj, "body": {"type": "file"}}
            if stage == "finish" and self.arm == "old-socket":
                writer.close()
                return
        if req == f"req-{self.arm}" and any(
            item["msgtype"] == "file" for item in self.posts.get(req, [])
        ):
            if self.arm == "media-unconfirmed":
                return  # record a real media frame, with no ACK—not an upload failure
            if self.arm == "media-rejected":
                obj = {**obj, "errcode": 40001}
        return await super().send(writer, obj, opcode)


def export_rows(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        rows = con.execute(
            """SELECT i.rowid,i.event,d.phase,d.status
            FROM bot_inbox i LEFT JOIN bot_delivery d ON d.event=i.event
            WHERE i.action='file' ORDER BY i.rowid,d.phase"""
        )
        groups = {}
        for _, event, phase, status in rows:
            if event not in groups:
                groups[event] = {}
            if phase is not None:
                groups[event][phase] = status
        return list(groups.values())


async def exercise(root, opts):
    home, project = root / "home", root / "foreground"
    home.mkdir(mode=0o700)
    project.mkdir()
    marker = "OWNER-PROJECT-8c30"
    (project / "owner-probe.txt").write_text(marker + "\n")
    env = {key: value for key, value in os.environ.items() if key in {"PATH", "LANG", "LC_ALL", "TMPDIR"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FixedModel)
    model.requests = []
    model.first_model_entered = threading.Event()
    model.reply_to_first_model = threading.Event()
    model.reply_to_first_model.set()
    thread = threading.Thread(target=model.serve_forever, daemon=True)
    thread.start()
    peer = Peer()
    server = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    launcher = opts.launcher.resolve(strict=True)
    tui = None
    started = False
    try:
        app, profile, _, seal, base = binary_setup(root, opts.fixture_bin, launcher, model, port, env, seed=False)
        tui = Tui(root, launcher, profile, env, cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        managed = root / "packages" / ".wecode-managed-v1" / "data-v1"
        private, = (p for p in managed.iterdir() if p.is_dir())
        settings = private / "settings.json"
        write(settings, dict(version=1, bot_id=BOT, secret=DUMMY, private_user=MEMBER,
                             notify_completion=True, fixture_peer=f"127.0.0.1:{port}"))
        settings.chmod(0o600)
        await tui.wait(label(BOT, legacy=True))
        await choose(tui, project)
        assert accepted(root)[0][1] == str(project.resolve())

        api(base, "/api/tasks", {"instance": "local", "task": "fixture-file-delivery-management"})
        confirm_seeded_connections(base, "fixture-file-delivery-management")
        occurrence = 0

        def manage(op):
            nonlocal occurrence
            occurrence += 1
            result = api(base, "/api/tasks/local/fixture-file-delivery-management/commands", {
                "id": f"fixture-file-delivery-{occurrence}",
                "name": PKG + "::wecom-bot." + op, "input": management_input(manage, op),
            })
            assert result["status"] == "succeeded", (op, result)
            return result["value"]

        started = manage("start")["start_requested"]
        assert started
        await peer.wait(lambda: peer.auths == 1 and peer.active is not None, "original socket")
        await peer.emit("original", QUERY)
        answer = (await peer.result("original"))["stream"]["content"]
        assert answer == "Verified " + marker and len(model.requests) == 2
        previous, = manage("status")["sessions"]
        db, = private.rglob("events.sqlite")
        outcomes = {}
        for i, arm in enumerate(CASES, 1):
            peer.arm = arm
            before_upload, before_auth = len(peer.upload_acks), peer.auths
            print(f"selected fixture arm: {arm}", file=sys.stderr, flush=True)
            await peer.emit(arm, "/file")
            await peer.wait(lambda: (found := export_rows(db)) and len(found) == i
                            and found[-1].get("control") not in (None, "sending"), arm)
            if opts.expect == "current" and arm in ("upload-rejected", "no-reference"):
                await peer.wait(lambda: export_rows(db)[-1].get("export_notice") == "confirmed",
                                f"{arm} has a separate ACKed notice")
            if arm in ("media-unconfirmed", "old-socket"):
                await peer.wait(lambda: peer.auths == before_auth + 1 and peer.active is not None,
                                "a new live generation after the original ACK loss")
            frames = peer.posts.get(f"req-{arm}", [])
            file = [v for v in frames if v["msgtype"] == "file"]
            notice = [v["stream"] for v in frames if v["msgtype"] == "stream"]
            assert len(file) <= 1 and len(notice) <= 1
            assert peer.upload_acks[before_upload:] == ["init", "chunk", "finish"]
            assert not file or file == [{"msgtype": "file", "file": {"media_id": "owned1"}}]
            assert peer.chunks == answer.encode()
            assert not notice or notice[0]["finish"] and "文件未发送" in notice[0]["content"]
            outcomes[arm] = {
                "upload_frames": peer.upload_acks[before_upload:],
                "file_messages": len(file),
                "text_notices": len(notice),
                "notice": notice[0]["content"] if notice else None,
                "receipt": export_rows(db)[-1],
                "new_connection": peer.auths != before_auth,
            }
        normalized = {arm: (p["file_messages"], p["text_notices"], p["receipt"])
                      for arm, p in outcomes.items()}
        expected = {
            "confirmed": (1, 0, {"control": "confirmed"}),
            "upload-rejected": (0, 0, {"control": "unknown"}),
            "no-reference": (0, 0, {"control": "unknown"}),
            "media-rejected": (1, 0, {"control": "unknown"}),
            "media-unconfirmed": (1, 0, {"control": "unknown"}),
            "old-socket": (0, 0, {"control": "unknown"}),
        }
        if opts.expect == "current":
            for arm in ("upload-rejected", "no-reference"):
                expected[arm] = (0, 1, {"control": "not_sent", "export_notice": "confirmed"})
            expected["media-rejected"] = (1, 0, {"control": "rejected"})
            expected["old-socket"] = (0, 0, {"control": "not_sent"})
        assert normalized == expected, normalized

        peer.arm = None
        before = export_rows(db)
        async def read_barrier(name):
            await peer.emit("barrier-" + name, "/status")
            seen = (await peer.result("barrier-" + name))["stream"]["content"]
            assert answer in seen

        await peer.emit("wrong-owner", "/file", sender="a-different-synthetic-owner")
        await read_barrier("wrong-owner")
        for arm in CASES:
            await peer.emit(arm, "/file", req=f"redelivery-{arm}")
            # Do not exhaust the normal four concurrent controls and mistake
            # a dropped fixture callback for proof that it would not replay.
            await read_barrier(arm)
        assert len(model.requests) == 2
        assert manage("status")["sessions"] == [previous]
        assert before == export_rows(db)
        assert len(peer.upload_acks) == len(CASES) * 3 and not peer.notices
        assert "req-wrong-owner" not in peer.posts and not any(
            key.startswith("redelivery-") for key in peer.posts
        )
        return dict(host_app_sha256=sha(app), author_fixture_sha256=sha(opts.fixture_bin),
                    installed_fixture_seal=seal, cases=outcomes,
                    original_content_bytes=len(answer.encode()),
                    original_content_sha256=hashlib.sha256(answer.encode()).hexdigest(),
                    same_original_session=True, model_requests=len(model.requests),
                    duplicate_upload_or_send=0, wrong_owner_upload_or_notice=0,
                    proactive_messages=0, real_wecom=False, real_model=False)
    finally:
        model.reply_to_first_model.set()
        if started:
            manage("stop")
        if tui is not None:
            await close_private_windows([tui], base)
        server.close()
        await server.wait_closed()
        model.shutdown()
        model.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--launcher", type=Path, required=True)
    p.add_argument("--fixture-bin", type=Path, required=True)
    p.add_argument("--expect", choices=("old", "current"), required=True)
    args = p.parse_args()
    args.fixture_bin = args.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="w255-") as directory:
        result = asyncio.run(asyncio.wait_for(exercise(Path(directory).resolve(), args), 100))
    print(json.dumps(result, ensure_ascii=False))
