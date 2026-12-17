#!/usr/bin/env python3
"""Three ordinary owner text terminal receipts on a normal installed host.

Use the same isolated host, separately built baseline/candidate fixture authors,
and separate new --proof directories. Only private loopback peers and synthetic data.
"""
import argparse
import asyncio
from contextlib import closing
import hashlib
import http.server
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import threading

from installed import (
    BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup,
    confirm_seeded_connections, dumped, management_input, sha, write,
)
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import accepted, choose, close_private_windows


ARMS = ("confirmed", "rejected", "unconfirmed")
INPUT = {arm: f"Read back synthetic terminal receipt {i}." for i, arm in enumerate(ARMS, 1)}
ANSWER = {arm: f"合成任务 {i} 已完成。🪶" for i, arm in enumerate(ARMS, 1)}
EXPECTED = {"confirmed": "confirmed", "rejected": "rejected", "unconfirmed": "unknown"}
NACK = 45009  # a definite, matching nonzero ACK from the isolated peer only
STATUS_PREFIX = "已完成。\n"
STATUS_BYTE_LIMIT = 20480
BOUNDARY_ARM = "byte-boundary"
BOUNDARY_INPUT = "Return the synthetic UTF-8 status at the wire byte limit."


def boundary_answer():
    utf8 = "中🪶"
    bytes_left = STATUS_BYTE_LIMIT - len(STATUS_PREFIX.encode())
    n, remainder = divmod(bytes_left, len(utf8.encode()))
    return utf8 * n + "x" * remainder


DELIVERY_NOTE = {
    "confirmed": "企微已确认接收（不代表已读）",
    "rejected": "企微明确拒绝接收",
    "unconfirmed": "企微是否接收尚未确认",
}


class FixedText(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            assert self.path == "/v1/chat/completions"
            req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            utterance = next(m["content"] for m in reversed(req["messages"]) if m["role"] == "user")
            if utterance == BOUNDARY_INPUT:
                arm, answer = BOUNDARY_ARM, boundary_answer()
            else:
                [arm] = [arm for arm in ARMS if INPUT[arm] == utterance]
                answer = ANSWER[arm]
            assert req.get("stream") is not True
            self.server.requests.append(arm)
            payload = dumped({"id": f"synthetic-{arm}", "choices": [{
                "index": 0, "message": {"role": "assistant", "content": answer},
                "finish_reason": "stop",
            }]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        except BaseException as exc:
            self.server.errors.append(type(exc).__name__)
            raise


class Peer(Synthetic):
    def __init__(self):
        super().__init__()
        self.terminal_ack = {}

    async def send(self, writer, obj, opcode=1):
        if opcode == 1 and isinstance(obj, dict) and "errcode" in obj:
            request_id = obj["headers"]["req_id"]
            arm = request_id.removeprefix("req-")
            if arm in ARMS and any(
                f.get("stream", {}).get("finish") is True for f in self.posts.get(request_id, [])
            ):
                assert arm not in self.terminal_ack, "duplicate original terminal send"
                if arm == "unconfirmed":
                    self.terminal_ack[arm] = None
                    return
                code = NACK if arm == "rejected" else 0
                await super().send(writer, {**obj, "errcode": code}, opcode)
                self.terminal_ack[arm] = code
                return
        await super().send(writer, obj, opcode)


def author_rows(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        return con.execute(
            """SELECT i.event,i.task,i.state,i.stop,d.status
               FROM bot_inbox i
               LEFT JOIN bot_delivery d ON d.event=i.event AND d.phase='final'
               WHERE i.action='submit' ORDER BY i.rowid"""
        ).fetchall()


def status_controls(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        return con.execute(
            """SELECT d.status FROM bot_inbox i
               LEFT JOIN bot_delivery d ON d.event=i.event AND d.phase='control'
               WHERE i.action='status' ORDER BY i.rowid"""
        ).fetchall()


def initial_origin_count(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        if "reply_origin" not in {row[1] for row in con.execute("PRAGMA table_info(bot_delivery)")}:
            return 0  # the old install is the real missing-provenance control
        return con.execute("""SELECT count(*) FROM bot_inbox b
                              JOIN bot_delivery d ON d.event=b.event AND d.phase='final'
                              WHERE b.action='submit' AND d.reply_origin='initial_ordinary_text_v1'""").fetchone()[0]


async def owner_status(peer, db, name, answer):
    before = len(status_controls(db))
    await peer.emit(name, "/status")
    body = (await peer.result(name))["stream"]["content"]
    await peer.wait(lambda: len(rows := status_controls(db)) == before + 1
                    and rows[-1] == ("confirmed",), "the new status frame got its own ACK")
    assert body.startswith(STATUS_PREFIX) and body.endswith(answer)
    return body


def owned_facts(base, session, answer):
    assert session["mode"] == "tools", session
    thread, run = session["threadId"], session["runId"]
    records = api(base, "/api/tasks/ag-ui-tools/" + thread)["records"]
    [origin] = [r["ChannelInputV1"] for r in records
                if r.get("ChannelInputV1", {}).get("run_id") == run]
    [submission] = [r["AgUiInputSubmission"] for r in records
                    if r.get("AgUiInputSubmission", {}).get("run_id") == run]
    assert origin["input_id"] == submission["input_id"]
    call = dumped(["ag-ui-tools", run, 0])
    assert sum(r.get("ModelIntent", {}).get("id") == call for r in records) == 1
    assert sum(r.get("ModelDispatch", {}).get("intent_id") == call for r in records) == 1
    [result] = [r["ModelResult"] for r in records if r.get("ModelResult", {}).get("intent_id") == call]
    assert answer in dumped(result)
    return records, hashlib.sha256(dumped(result).encode()).hexdigest()


async def boundary_status(peer, db, base, manage, old_rows, sessions):
    answer = boundary_answer()
    msg = await peer.emit(BOUNDARY_ARM, BOUNDARY_INPUT)
    final = (await peer.result(BOUNDARY_ARM))["stream"]
    assert final["content"] == answer
    await peer.wait(lambda: len(rows := author_rows(db)) == len(old_rows) + 1
                    and rows[-1][-1] == "confirmed", "original long reply got its own ACK")
    before = author_rows(db)
    assert before[:-1] == old_rows and before[-1][2:] == ("completed", 0, "confirmed")
    [session] = manage("status")["sessions"]
    assert session["runId"] not in {v["runId"] for v in sessions.values()}
    rows, original = owned_facts(base, session, answer)
    visible = await owner_status(peer, db, "status-" + BOUNDARY_ARM, answer)
    expected = (STATUS_PREFIX + answer).encode()
    assert len(expected) == STATUS_BYTE_LIMIT and visible.encode() == expected
    assert author_rows(db) == before
    _, readback = owned_facts(base, session, answer)
    records_url = "/api/tasks/ag-ui-tools/" + session["threadId"]
    assert readback == original and api(base, records_url)["records"] == rows
    await peer.emit(BOUNDARY_ARM, BOUNDARY_INPUT, req="repeat-" + BOUNDARY_ARM)
    shape = {"bytes": len(visible.encode()),
             "sha256": hashlib.sha256(visible.encode()).hexdigest(),
             "original_answer_bytes": len(answer.encode()),
             "original_model_result_sha256": original,
             "no_note_or_additional_truncation": True}
    return shape, before, msg, records_url, rows


async def exercise(root, opts):
    home, project = root / "home", root / "owner-project"
    home.mkdir(mode=0o700)
    project.mkdir(mode=0o700)
    env = {k:v for k,v in os.environ.items() if k in {"PATH", "LANG", "LC_ALL", "TMPDIR"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    peer = Peer()
    wire = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    port = wire.sockets[0].getsockname()[1]
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FixedText)
    model.requests, model.errors = [], []
    worker = threading.Thread(target=model.serve_forever, daemon=True)
    worker.start()
    tui = None
    started = False
    try:
        app, profile, _, seal, base = binary_setup(
            root, opts.fixture_bin, opts.launcher, model, port, env, seed=False,
        )
        assert app == opts.launcher.parent / "wecode-app", app
        tui = Tui(root, opts.launcher, profile, env, cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        private, = (p for p in (root / "packages/.wecode-managed-v1/data-v1").iterdir() if p.is_dir())
        settings = private / "settings.json"
        # Existing old basic synthetic fixture; present/no change to production owner validation.
        write(settings, dict(version=1, bot_id=BOT, secret=DUMMY, private_user=MEMBER,
                             notify_completion=True, fixture_peer=f"127.0.0.1:{port}"))
        settings.chmod(0o600)
        await tui.wait(label(BOT, legacy=True))
        await choose(tui, project)
        [(package, directory, binding)] = accepted(root)
        assert package == PKG and directory == str(project.resolve()) and binding
        task = "fixture-terminal-text-receipts"
        api(base, "/api/tasks", {"instance":"local", "task":task})
        confirm_seeded_connections(base, task)
        counter = 0

        def manage(op):
            nonlocal counter
            params = management_input(manage, op)
            counter += 1
            v = api(base, f"/api/tasks/local/{task}/commands", {
                "id":f"text-delivery-{counter}", "name":PKG+"::wecom-bot."+op, "input":params,
            })
            assert v["status"] == "succeeded", (op, v["status"])
            return v["value"]

        assert manage("start")["start_requested"]
        started = True
        await peer.wait(lambda: peer.auths == 1 and peer.active is not None, "original author subscribed")
        db, = private.rglob("events.sqlite")
        assert not author_rows(db)
        results = {}
        sessions = {}
        for ordinal, arm in enumerate(ARMS, 1):
            sockets = peer.auths
            callback = await peer.emit(arm, INPUT[arm])
            await peer.wait(lambda: arm in peer.terminal_ack, "actual response and ACK policy")
            await peer.wait(lambda: len(rows := author_rows(db)) == ordinal
                            and rows[-1][-1] not in (None, "sending"), "durable final transport receipt")
            if arm == "unconfirmed":
                await peer.wait(lambda: peer.auths == sockets + 1 and peer.active is not None,
                                "fresh connection after the actual missing ACK", 15)
            else:
                assert peer.auths == sockets, "unexpected reconnect before transport settled"
            [final] = [body["stream"] for body in peer.posts[callback]
                       if body.get("stream", {}).get("finish") is True]
            assert final["content"] == ANSWER[arm]
            assert all(frame["stream"]["id"] == final["id"] for frame in peer.posts[callback])
            session, = manage("status")["sessions"]
            sessions[arm] = session
            records, result_sha = owned_facts(base, session, ANSWER[arm])
            event, original_task, state, stop, delivery = author_rows(db)[-1]
            assert event and original_task and state == "completed" and stop == 0
            with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as con:
                (timing_json,), = con.execute(
                    "SELECT timing FROM bot_delivery WHERE event=? AND phase='final'", (event,))
            timing = json.loads(timing_json)
            assert timing.keys() == {"received_unix_ms", "host_observed_ms",
                                     "wire_started_ms", "wire_elapsed_ms", "polls"}
            assert all(type(value) is int and value >= 0 for value in timing.values())
            assert timing["received_unix_ms"] > 0
            assert timing["host_observed_ms"] <= timing["wire_started_ms"]
            results[arm] = {"wire_final_frames": 1, "wire_utf8_bytes": len(ANSWER[arm].encode()),
                            "wire_sha256": hashlib.sha256(ANSWER[arm].encode()).hexdigest(),
                            "peer_ack_code": peer.terminal_ack[arm], "terminal_task": state,
                            "delivery_receipt": delivery, "new_generation": peer.auths - sockets,
                            "timing": timing,
                            "original_record_count_at_read": len(records),
                            "original_model_result_sha256": result_sha}
            if opts.original_delivery_status:
                results[arm]["owner_status"] = await owner_status(
                    peer, db, "delivery-state-" + arm, ANSWER[arm],
                )
                # The status response got ACK 0; the original rejection or
                # uncertainty must not be replaced by that new control receipt.
                assert author_rows(db)[-1][-1] == delivery
        assert len({session["runId"] for session in sessions.values()}) == len(ARMS)
        assert tuple(model.requests) == ARMS and not model.errors
        original_rows = author_rows(db)
        assert len({row[0] for row in original_rows}) == len(ARMS)
        assert len({row[1] for row in original_rows}) == len(ARMS)
        last_thread = sessions[ARMS[-1]]["threadId"]
        originals = {session["threadId"]: api(base, "/api/tasks/ag-ui-tools/" + session["threadId"])
                     for session in sessions.values()}
        present = sum(len(peer.posts.get("req-" + arm, [])) for arm in ARMS)
        for arm in ARMS:
            await peer.emit(arm, INPUT[arm], req="repeat-" + arm)
            await peer.emit("original-read-" + arm, "/status")
            read = (await peer.result("original-read-" + arm))["stream"]["content"]
            assert ANSWER[ARMS[-1]] in read, "fresh status did not reach the same bound conversation"
        if opts.original_delivery_status:
            observer = "other-sender-status"
            controls = len(status_controls(db))
            await peer.emit(observer, "/status", sender="ungranted-fixture-observer")
            witness = await owner_status(peer, db, "owner-after-observer", ANSWER[ARMS[-1]])
            assert witness == results[ARMS[-1]]["owner_status"]
            assert not peer.posts.get("req-" + observer)
            assert len(status_controls(db)) == controls + 1
        assert manage("status")["sessions"] == [sessions[ARMS[-1]]]
        assert all(api(base, "/api/tasks/ag-ui-tools/" + thread) == prior
                   for thread, prior in originals.items()), last_thread
        assert not any(k.startswith("repeat-") for k in peer.posts)
        assert sum(len(peer.posts.get("req-" + arm, [])) for arm in ARMS) == present
        assert not peer.notices and not peer.error
        assert author_rows(db) == original_rows and tuple(model.requests) == ARMS and not model.errors
        all_rows, requests = original_rows, ARMS
        if opts.original_delivery_status:
            byte_case, all_rows, byte_request, byte_url, byte_records = await boundary_status(
                peer, db, base, manage, original_rows, sessions,
            )
            requests += (BOUNDARY_ARM,)
        manage("stop")
        await peer.wait(lambda: peer.active is None and not peer.clients, "isolated author finished")
        started = False
        assert author_rows(db) == all_rows and tuple(model.requests) == requests and not model.errors
        assert not any(k.startswith("repeat-") for k in peer.posts) and not peer.notices and not peer.error
        proof = {"scope":"ordinary native same-owner text replies with synthetic transport",
                "host_app_sha256":sha(app), "launcher_sha256":sha(opts.launcher),
                "fixture_author_sha256":sha(opts.fixture_bin), "package_seal":seal,
                "cases":results, "model_requests":len(model.requests), "same_originals_after_readback":True,
                "duplicate_delivery_frames":sum(len(frames) for key, frames in peer.posts.items()
                                                 if key.startswith("repeat-")),
                "proactive_messages":len(peer.notices), "real_wecom":False, "real_model":False}
        if opts.original_delivery_status:
            assert not peer.posts.get("req-" + observer)
            assert len(status_controls(db)) == controls + 2
            assert sum(frame.get("stream", {}).get("finish") is True
                       for frame in peer.posts[byte_request]) == 1
            assert api(base, byte_url)["records"] == byte_records
            proof["byte_boundary"] = byte_case
            proof["status_scope"] = {
                "owner_status_replies_checked_for_own_ack":len(ARMS)+2,
                "other_sender_responses":len(peer.posts.get("req-" + observer, [])),
                "initial_origin_count":initial_origin_count(db),
            }
        return proof
    finally:
        try:
            if started:
                manage("stop")
        finally:
            try:
                if tui is not None:
                    await close_private_windows([tui], base)
            finally:
                wire.close()
                await wire.wait_closed()
                await asyncio.to_thread(model.shutdown)
                model.server_close()
                worker.join(timeout=3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", required=True, type=Path)
    parser.add_argument("--fixture-bin", required=True, type=Path)
    parser.add_argument("--proof", required=True, type=Path)
    parser.add_argument("--original-delivery-status", action="store_true")
    args = parser.parse_args()
    args.launcher = args.launcher.resolve(strict=True)
    args.fixture_bin = args.fixture_bin.resolve(strict=True)
    assert args.launcher.name == "wecode"
    os.umask(0o077)
    args.proof.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(prefix="w255-text-") as stage:
        report = asyncio.run(asyncio.wait_for(exercise(Path(stage).resolve(), args), 100))
    write(args.proof / "summary.json", report)
    print(dumped(report))
    actual = {arm: item["delivery_receipt"] for arm, item in report["cases"].items()}
    assert actual == EXPECTED, f"transport receipt mismatch: {actual}, expected {EXPECTED}"
    if args.original_delivery_status:
        actual_status = {arm: item["owner_status"] for arm, item in report["cases"].items()}
        expected_status = {arm: f"已完成。\n原回复投递：{DELIVERY_NOTE[arm]}。\n\n{ANSWER[arm]}"
                           for arm in ARMS}
        assert actual_status == expected_status, f"missing or wrong original delivery status: {actual_status}"
        assert report["status_scope"] == {"owner_status_replies_checked_for_own_ack":5,
                                          "other_sender_responses":0, "initial_origin_count":4}
