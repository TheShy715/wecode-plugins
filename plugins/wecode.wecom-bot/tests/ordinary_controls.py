"""Ordinary owner controls on the actual installed App, with a deterministic model."""
import hashlib
import json
import re

from installed import api, dumped
from ordinary_owner import input_has_source

FILE = "stock-label.txt"
CORRECTION = "Correction: change the same label count to 17."
FRESH = "Start a separate shipment note."
FRESH_REPLY = "Separate shipment noted."
FIRST = re.compile(r"Batch (QA-[a-f0-9]{8}): create a stock label for 13\.")
CREATED = "Stock label created."
CORRECTED = "Stock label corrected."
STATUS = "/status"
NEW = "/new"


def label(batch, count):
    return f"batch={batch}\ncount={count}\n"


def reply(user, messages, receipts, tools, call):
    """Derive tool inputs from actual incoming text and prior public history."""
    users = [m["content"] for m in messages if m["role"] == "user"]
    assert {"write", "edit"}.issubset(tools) and "inventory_count" not in tools
    if user == FRESH:
        assert users == [user] and all(m["role"] != "tool" for m in messages)
        assert not any(marker in dumped(messages) for marker in (CREATED, CORRECTED, FILE))
        return {"role": "assistant", "content": FRESH_REPLY}
    original, = (FIRST.fullmatch(text) for text in users if FIRST.fullmatch(text))
    batch = original.group(1)
    if user == CORRECTION:
        assert len(users) == 2 and users[-1] == user
        assert any(m["role"] == "assistant" and m.get("content") == CREATED for m in messages)
        if not receipts:
            corrected = int(re.search(r"to (\d+)\.", user).group(1))
            return call("edit", {"path": FILE, "old_text": label(batch, 13),
                                 "new_text": label(batch, corrected)}, 1)
        edit, = map(json.loads, receipts)
        assert edit["value"]["replacements"] == 1, edit
        return {"role": "assistant", "content": CORRECTED}
    assert FIRST.fullmatch(user) and users == [user]
    if not receipts:
        return call("write", {"path": FILE, "content": label(batch, 13)}, 0)
    written, = map(json.loads, receipts)
    assert written["value"]["created"] is True, written
    return {"role": "assistant", "content": CREATED}


async def check(peer, open_history_tui, model, base, project, daemon, manage, initial):
    """Do not use task mutations or a substitute RPC for any business control."""
    def chats():
        return {row["threadId"]: row for row in api(base, "/api/ag-ui/chats/tools")["chats"]}

    def current():
        session, = manage("status")["sessions"]
        assert session["mode"] == "tools"
        return session["threadId"], session["runId"]

    def book(thread):
        return api(base, "/api/tasks/ag-ui-tools/" + thread)["records"]

    async def outcome(event, text, expected):
        await peer.emit(event, text)
        stream = (await peer.result(event))["stream"]
        assert stream["finish"] and stream["content"] == expected, (event, stream, model.errors)
        assert [item["stream"] for item in peer.posts["req-" + event]
                if item["stream"]["finish"]] == [stream]

    batch = FIRST.fullmatch(initial).group(1)
    artifact = project / FILE
    negative = daemon / FILE
    assert not artifact.exists()
    negative.write_text("DAEMON PROJECT: not the bound source\n")
    await outcome("label-create", initial, CREATED)
    assert artifact.read_bytes() == label(batch, 13).encode()
    created_hash = hashlib.sha256(artifact.read_bytes()).hexdigest()
    old_thread, old_run = current()

    # Unpaired controls have no authority over the existing author's head.
    await peer.emit("unpaired-reset", NEW, sender="not-the-owner")
    await outcome("label-correct", CORRECTION, CORRECTED)
    corrected_thread, corrected_run = current()
    assert corrected_thread == old_thread and corrected_run != old_run
    assert artifact.read_bytes() == label(batch, 17).encode()
    before = artifact.stat().st_mtime_ns
    corrected_hash = hashlib.sha256(artifact.read_bytes()).hexdigest()
    assert negative.read_text() == "DAEMON PROJECT: not the bound source\n"
    old_book = book(old_thread)
    calls = [r["PluginDispatch"]["id"] for r in old_book if "PluginDispatch" in r]
    results = {r["PluginResult"]["id"]: json.loads(r["PluginResult"]["outcome"])
               for r in old_book if "PluginResult" in r}
    assert len(calls) == len(set(calls)) == 2 and set(calls) == set(results)
    assert results[calls[0]]["value"]["created"] is True
    assert results[calls[1]]["value"]["replacements"] == 1
    assert len(model.observed) == 4 and not model.errors

    await outcome("old-status", STATUS, "已完成。\n" + CORRECTED)
    assert len(model.observed) == 4
    old_chats = chats()
    assert set(old_chats) == {old_thread}
    await outcome("open-fresh", NEW, "已开始新会话。")
    assert len(model.observed) == 4 and chats() == old_chats and book(old_thread) == old_book
    await outcome("new-status-before-input", STATUS, "此会话还没有任务。")
    await outcome("new-business", FRESH, FRESH_REPLY)
    fresh_thread, fresh_run = current()
    assert fresh_thread != old_thread and fresh_run not in (old_run, corrected_run)
    assert set(chats()) == {old_thread, fresh_thread}
    assert len(model.observed) == 5
    new_book = book(fresh_thread)
    assert not any("PluginDispatch" in r for r in new_book)

    for event, text in (("label-create", initial), ("label-correct", CORRECTION),
                        ("open-fresh", NEW), ("new-business", FRESH)):
        await peer.emit(event, text, req="duplicate-" + event)
    await outcome("new-status-after-replays", STATUS, "已完成。\n" + FRESH_REPLY)
    assert current() == (fresh_thread, fresh_run)
    assert not any(r.startswith("duplicate-") or r == "req-unpaired-reset" for r in peer.posts)
    assert book(old_thread) == old_book and book(fresh_thread) == new_book

    # Ordinary session navigation, not the author history panel or model replay.
    tui = open_history_tui()
    await tui.wait("Ctrl+J")
    tui.text("/sessions")
    await tui.wait("之前的会话")
    await tui.wait("筛选")
    tui.keys("-l", batch)
    await tui.select(batch)
    await tui.wait(CORRECTED)
    frame = tui.screen()
    assert input_has_source(frame.splitlines(), "来自外部聊天", CORRECTION)
    assert FRESH_REPLY not in frame
    assert book(old_thread) == old_book and book(fresh_thread) == new_book
    assert artifact.stat().st_mtime_ns == before and artifact.read_bytes() == label(batch, 17).encode()
    assert len(model.observed) == 5 and not model.errors and not peer.notices
    return dict(
        initial_label_sha256=created_hash, corrected_label_sha256=corrected_hash,
        correction_kept_same_thread_and_changed_run=True, actual_write_and_edit_results=len(results),
        bound_workspace_only=True, unpaired_reset_replies=0, new_command_model_requests=0,
        new_command_precreated_chats=0, new_input_uses_separate_thread=True,
        new_input_received_only_new_history=True, history_reopened_in_tui_sessions=True,
        old_and_new_task_records_unchanged=True, model_requests_after_replays_or_history=0,
        extra_tool_effects=0, duplicate_callback_frames=0, business_final_frames=3,
    )
