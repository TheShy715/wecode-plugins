"""Prove additive 0.1.12 inbox schema on an older author's real SQLite.

Only the independently built synthetic-feature author binaries and loopback
peers are used. The previous 0.1.11 binary really creates the first message,
host-task reference and delivery receipt. No SQL is used to seed or mutate data.
This is narrower than legacy_migration.py and does not repeat its lock cases.
"""
import argparse
import asyncio
import hashlib
import json
from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import threading

from installed import row_target
from installed import BOT, DUMMY, MEMBER, Synthetic, dumped, sha
from legacy_migration import TEXT, background, call, confirm_legacy, end
from notifications import Host, Rpc


TABLES = ("bot_scopes", "bot_inbox", "bot_delivery", "bot_authorities")
NEW_COLUMNS = ("resume_from", "resume_applied")
EVENT = "retained-older-event"


class PublishedReadRpc(Rpc):
    def out(self, obj):
        super().out(obj)
        self.wfile.flush()
        result = obj.get("result")
        if isinstance(result, dict) and "id" in result:
            self.server.published_reads.append((result["id"], result["status"]["state"]))


class ObservedPeer(Synthetic):
    def __init__(self):
        super().__init__()
        self.replies = []
        self.drained = 0

    async def conn(self, reader, writer):
        # The shared peer consumes every frame through the remote close/EOF.
        await super().conn(reader, writer)
        await writer.wait_closed()
        self.drained += 1

    async def send(self, writer, obj, opcode=1):
        await super().send(writer, obj, opcode)
        if isinstance(obj, dict) and "errcode" in obj:
            # The shared parser only ACKs after receiving the full author frame.
            self.replies.append(obj["headers"]["req_id"])

    def observed(self):
        passive = sum(len(items) for items in self.posts.values())
        proactive = len(self.notices)
        other = sum(not request.startswith(("aibot_subscribe-", "ping-"))
                    for request in self.replies) - passive - proactive
        assert other >= 0
        return {
            "passive_frames": passive,
            "terminal_frames": sum(
                body.get("msgtype") != "stream" or body["stream"]["finish"]
                for items in self.posts.values() for body in items),
            "proactive_frames": proactive,
            "other_business_frames": other,
        }



def schemas(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        return {table: tuple(row[0] for row in conn.execute(
            "SELECT name FROM pragma_table_info(?) ORDER BY cid", (table,)))
                for table in TABLES}


def read_ledger(db, columns):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        result = {}
        for table in TABLES:
            projection = ", ".join('"' + name.replace('"', '""') + '"' for name in columns[table])
            result[table] = conn.execute(f"SELECT {projection} FROM {table} ORDER BY rowid").fetchall()
        return result


async def exercise(old, current, state):
    host = Host()
    host.state = "COMPLETED"
    host.RequestHandlerClass = PublishedReadRpc
    host.published_reads = []
    thread = threading.Thread(target=host.serve_forever, daemon=True)
    thread.start()
    peer = ObservedPeer()
    server = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    settings = state / "settings.json"
    settings.write_text(dumped({"version": 1, "bot_id": BOT, "secret": DUMMY,
                               "private_user": MEMBER, "fixture_peer":
                               f"127.0.0.1:{server.sockets[0].getsockname()[1]}"}))
    settings.chmod(0o600)
    db = state / "events.sqlite"
    owner = None
    try:
        assert call(old, state, "start")["value"]["start_requested"]
        owner = await background(old, "0.1.11", state, host.port)
        await peer.wait(lambda: peer.auths == 1 and peer.active is not None, "prior author subscribes")
        await peer.emit(EVENT, TEXT)
        assert "archive-73" in (await peer.result(EVENT))["stream"]["content"]
        old_columns = schemas(db)
        assert not any(column in old_columns["bot_inbox"] for column in NEW_COLUMNS)
        await peer.wait(lambda: any(r[1:] == ("final", "confirmed") for r in
                                    read_ledger(db, old_columns)["bot_delivery"]),
                        "old author saved actual final ACK")
        await end(owner)
        owner = None
        await peer.wait(lambda: peer.drained == 1 and not peer.clients,
                        "prior author's entire wire is drained")
        initial_counts = peer.observed()
        assert initial_counts == {"passive_frames": 1, "terminal_frames": 1,
                                  "proactive_frames": 0, "other_business_frames": 0}
        originals = host.sends
        original = read_ledger(db, old_columns)
        assert all(original[table] for table in TABLES), original.keys()
        assert host.sends == 1
        before_sha = sha(db)
        identity = call(old, state, "list")["value"]["bots"]
        old_row, = identity
        original_profile = sha(state / "legacy-settings.json")
        expected_scope = [{"name": "私聊", "mode": "a2a", "threadId": host.ctx, "runId": "opaque-task-73"}]
        assert old_row["sessions"] == expected_scope and old_row["start_requested"]

        readback, = call(current, state, "list")["value"]["bots"]
        assert readback["bot_key"] == old_row["bot_key"] and readback["sessions"] == expected_scope
        assert sha(db) == before_sha and schemas(db) == old_columns

        repeat_checks = []

        async def open_and_repeat(executable, version, count):
            nonlocal owner
            owner = await background(executable, version, state, host.port)
            await peer.wait(lambda: peer.auths == count and peer.active is not None,
                            f"{version} original authorized subscription")
            want = dict(old_columns, bot_inbox=old_columns["bot_inbox"] + NEW_COLUMNS)
            assert schemas(db) == want and read_ledger(db, old_columns) == original
            defaults = read_ledger(db, dict(want, bot_inbox=NEW_COLUMNS))["bot_inbox"]
            assert defaults == [(None, 0)] * len(original["bot_inbox"])
            before = peer.observed()
            sends, cancels, reads = host.sends, host.cancels, len(host.published_reads)
            await peer.emit(EVENT, TEXT, req=f"duplicate-after-open-{count}")
            await peer.wait(lambda: len(host.published_reads) > reads,
                            f"{version} returns the exact original task response")
            # The Rust worker holds CallbackWriter for this msgid until its whole
            # handle/settle call exits. A second completed GetTask on the same
            # msgid therefore witnesses that the measured replay really settled
            # while online, not that the probe stopped a still-pending worker.
            for attempt in range(12):
                await peer.emit(EVENT, TEXT, req=f"replay-settlement-witness-{count}-{attempt}")
                try:
                    await peer.wait(lambda: len(host.published_reads) > reads + 1,
                                    f"{version} reclaims the original event", 0.25)
                    break
                except AssertionError as error:
                    if peer.error is not None or not str(error).startswith("timeout: "):
                        raise
            else:
                raise AssertionError("same event did not become available after replay")
            r, = call(executable, state, "list")["value"]["bots"]
            assert r["bot_key"] == old_row["bot_key"] and r["sessions"] == expected_scope
            await end(owner)
            owner = None
            await peer.wait(lambda: peer.drained == count and not peer.clients,
                            f"{version} drains every recorded frame")
            after = peer.observed()
            reads_since = host.published_reads[reads:]
            assert reads_since == [(expected_scope[0]["runId"], "TASK_STATE_COMPLETED")] * 2
            assert host.sends == sends and host.cancels == cancels and before == after
            assert read_ledger(db, old_columns) == original and peer.error is None
            repeat_checks.append({
                "version": version,
                "completed_original_reads": reads_since,
                "additional_host_submissions": host.sends - sends,
                "additional_host_cancels": host.cancels - cancels,
                "business_frames_after_eof": {name: after[name] - before[name] for name in before},
                "same_event_witness_attempts": attempt + 1,
                "same_scope_and_original_projection_after_eof": True,
            })

        await open_and_repeat(current, "0.1.12", 2)
        after_schema_sha = sha(db)
        await open_and_repeat(old, "0.1.11", 3)
        assert sha(state / "legacy-settings.json") == original_profile
        current_row, = call(current, state, "list")["value"]["bots"]
        post = call(current, state, "stop", **row_target(confirm_legacy(current, state, current_row), "stop"))["value"]
        assert not post["start_requested"] and post["sessions"] == expected_scope
        assert not (state / "background.enabled").exists()
        return {
            "older_author_sha256": sha(old), "current_author_sha256": sha(current),
            "older_version": "0.1.11", "current_version": "0.1.12",
            "original_file_sha256": before_sha, "first_new_run_file_sha256": after_schema_sha,
            "unchanged_old_projection_sha256": hashlib.sha256(dumped(original).encode()).hexdigest(),
            "original_rows_by_table": {k: len(v) for k, v in original.items()},
            "new_inbox_columns": list(NEW_COLUMNS), "old_records_default_resume_columns": True,
            "current_first_read_kept_original_file_bytes": True,
            "original_task_and_owner_slot_preserved": True,
            "old_author_reopened_after_extension": True,
            "original_host_submissions": originals,
            "original_business_frames_after_eof": initial_counts,
            "duplicate_extra_host_submissions": sum(c["additional_host_submissions"] for c in repeat_checks),
            "duplicate_extra_final_replies": sum(
                c["business_frames_after_eof"]["terminal_frames"] for c in repeat_checks),
            "settled_replays": repeat_checks, "subscriptions": peer.auths,
            "gracefully_drained_connections": peer.drained,
            "explicit_stop_released_lease": True, "real_models_or_wecom": False,
        }
    finally:
        if owner is not None and owner.returncode is None:
            owner.stdin.close()
            await asyncio.wait_for(owner.wait(), 10)
        for client in list(peer.clients):
            client.close()
        server.close()
        await server.wait_closed()
        host.shutdown()
        host.server_close()
        thread.join(2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wecode-older-ledger-") as tmp:
        state = Path(tmp) / "bot"
        state.mkdir(mode=0o700)
        print(json.dumps(asyncio.run(exercise(args.old.resolve(), args.new.resolve(), state)), indent=2))
