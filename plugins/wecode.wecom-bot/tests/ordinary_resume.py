"""One ordinary installed WeCom journey: confirmed work survives a deliberate Stop.

Real native host/author, real foreground TUI and file tools, fixed synthetic WS
and model HTTP peers. No external channel, credentials, purchase or score.
"""
import hashlib
import json
import re
import time
from urllib.parse import urlencode

from installed import BOT, api, dumped
from native_panel import label

OPEN = "Open a stock handoff for the confirmed count."
OPENED = "Stock handoff opened."
LOCAL = "Synthetic local-only handoff detail PRIVATE-RESUME-INPUT."
LOCAL_ACK = "Private instruction recorded. PRIVATE-RESUME-REPLY."
INITIAL = "Prepare a batch label before asking which branch to use."
LATER = "Read the confirmed label; create only the dispatch handoff."
UNKNOWN = "Wait for the upstream dispatch acknowledgement."
BLOCKED = "Do not repeat the unconfirmed send; continue in the same task."
FILE = "resume-confirmed-label.txt"
BYTES = b"Fixture confirmed stock: 19\n"
REMAINING = "resume-dispatch-handoff.txt"
QUESTION = "Which synthetic branch is ready? PRIVATE-RESUME-QUESTION"
PROGRESS = "The batch label is ready. Waiting for the dispatch branch."
FINAL = "The remaining handoff is ready. Confirmed units: "
MODEL_USERS = (OPEN, LOCAL, INITIAL, LATER, UNKNOWN)


def reply(model, user, messages, receipts, tools, call, questions):
    wire = dumped(messages)
    assert "write" in tools and "read" in tools and "inventory_count" not in tools
    if user == OPEN:
        assert not receipts
        return {"role": "assistant", "content": OPENED}
    if user == LOCAL:
        assert "PRIVATE-RESUME-INPUT" in wire and not receipts
        return {"role": "assistant", "content": LOCAL_ACK}
    assert not any(marker in wire for marker in ("PRIVATE-RESUME-INPUT", "PRIVATE-RESUME-REPLY")), wire
    if user == UNKNOWN:
        assert not receipts and OPENED in wire
        assert model.release.wait(timeout=25), "fixture never closed the outstanding HTTP exchange"
        # The request actually reached the peer. Close without a response,
        # so its effects cannot be described as either confirmed or not sent.
        return None
    if user == LATER:
        assert OPENED in wire and INITIAL in wire and "/resume " not in wire
        assert "PRIVATE-RESUME-QUESTION" not in wire, wire
        if not receipts:
            return call("read", {"path": FILE}, 0)
        if len(receipts) == 1:
            content = json.loads(receipts[0])
            raw = re.search(r"Fixture confirmed stock: (\d+)", dumped(content))
            assert raw, content
            model.derived_units = int(raw.group(1))
            return call("write", {"path": REMAINING, "content": f"Dispatch: {model.derived_units}\n"}, 1)
        assert len(receipts) == 2 and json.loads(receipts[1])["value"]["created"] is True, receipts
        return {"role": "assistant", "content": FINAL + str(model.derived_units)}

    assert user == INITIAL and "ask_user" in tools
    if not receipts:
        return call("write", {"path": FILE, "content": BYTES.decode()}, 0)
    assert json.loads(receipts[0])["value"]["created"] is True
    if len(receipts) == 1:
        offer = dict(questions[0], question=QUESTION)
        return call("ask_user", {"questions": [offer], "continue_work": True}, 1)
    assert len(receipts) == 2
    assert json.loads(receipts[1])["value"]["status"] == "awaiting_user", receipts
    return {"role": "assistant", "content": PROGRESS}


async def check(peer, tui, open_history_tui, model, base, project, manage, local_wins=False, old_host=False):
    def current():
        session, = manage("status")["sessions"]
        assert session["mode"] == "tools"
        return session["threadId"], session["runId"]

    async def outcome(event, text):
        await peer.emit(event, text)
        stream = (await peer.result(event))["stream"]
        assert stream["finish"], stream
        return stream["content"]

    def control(thread, run):
        return api(base,f"/api/ag-ui/tools/threads/{thread}/runs/{run}/control")

    def book(thread):
        return api(base, "/api/tasks/ag-ui-tools/" + thread)["records"]

    assert "下一步" in await outcome("bad-usage", "/resume")
    assert not model.observed
    assert await outcome("handoff-open", OPEN) == OPENED
    old_thread, _ = current()
    await tui.select(label(BOT,legacy=True), key="Tab")
    await tui.select("私聊")
    await tui.wait(OPENED)
    tui.text(LOCAL)
    await tui.wait(LOCAL_ACK, limit=20)

    await peer.emit("resume-prepare", INITIAL)
    await peer.wait(lambda: model.errors or any("本机" in x["stream"]["content"]
                    for x in peer.posts.get("req-resume-prepare", [])), "deferred local question phase")
    assert not model.errors, model.errors
    original_thread, old_run = current()
    assert original_thread == old_thread
    await peer.wait(lambda: model.errors or len(model.observed) == 5 and PROGRESS in dumped(book(old_thread)),
                    "confirmed artifact and progress are saved before Stop")
    assert not model.errors, model.errors
    artifact = project / FILE
    remaining = project / REMAINING
    assert artifact.read_bytes() == BYTES and not remaining.exists()
    artifact_mtime = artifact.stat().st_mtime_ns
    assert control(old_thread, old_run)["workerActiveHere"]
    stop = await outcome("remote-stop", "/stop")
    assert "停止" in stop and "/resume" in stop, stop
    old_terminal = (await peer.result("resume-prepare"))["stream"]
    assert "停" in old_terminal["content"] and PROGRESS not in old_terminal["content"]
    await peer.wait(lambda: not control(old_thread,old_run)["workerActiveHere"], "stopped native worker drains")
    settled = control(old_thread, old_run)
    assert settled["stopRequested"] and settled["resumeEligible"] and not settled["unresolvedDispatch"], settled
    stopped = book(old_thread)
    assert len(model.observed) == 5

    await peer.emit("foreign-resume", "/resume " + LATER, sender="different-person")
    assert "停止" in await outcome("before-resume", "/status")
    assert stopped == book(old_thread) and "req-foreign-resume" not in peer.posts

    if old_host:
        answer = await outcome("old-host-continuation", "/resume " + LATER)
        assert "不支持" in answer and "没有提交" in answer, answer
        await peer.emit("old-host-continuation", "/resume " + LATER, req="duplicate-old-host")
        await outcome("old-host-barrier", "/status")
        assert "duplicate-old-host" not in peer.posts
        assert book(old_thread) == stopped and len(model.observed) == 5 and not remaining.exists()
        return dict(recovery_not_supported_on_old_host=True, old_epoch_unchanged=True,
                    model_delta=0, no_fallback_before_or_after_duplicate=True)

    if local_wins:
        # The first viewer can still show its own earlier local turn. Reopen
        # the actual stopped conversation from the ordinary session list.
        local = open_history_tui()
        await local.wait("Ctrl+J")
        local.text("/sessions")
        await local.wait("之前的会话")
        local.keys("-l", OPEN)
        await local.select(OPEN)
        await local.wait(PROGRESS)
        assert not control(old_thread, old_run)["resumed"]
        local.keys("C-r")
        await peer.wait(lambda: control(old_thread, old_run)["resumed"], "native local Ctrl+R")
        local_ledger = book(old_thread)
        assert local_ledger[:len(stopped)] == stopped
        local_tail = local_ledger[len(stopped):]
        assert not any(set(row) & {"Input", "AgUiInputSubmission", "ChannelInputV1", "ModelIntent",
                                   "ModelDispatch", "PluginIntent", "PluginDispatch"} for row in local_tail)
        assert len(model.observed) == 5 and not remaining.exists()
    answer = await outcome("new-continuation", "/resume " + LATER)
    assert answer == FINAL + "19" and not model.errors, (answer,model.errors)
    after_thread, after_run = current()
    assert after_thread == old_thread and after_run != old_run
    resumed = book(old_thread)
    assert resumed[:len(stopped)] == stopped
    tail = resumed[len(stopped):]
    advance, = [r["EpochAdvanced"] for r in tail if "EpochAdvanced" in r]
    assert (advance["from"],advance["to"]) == (settled["epoch"], settled["epoch"] + 1)
    assert advance["id"].startswith("ch-resume-") is not local_wins, advance
    assert artifact.read_bytes() == BYTES and artifact.stat().st_mtime_ns == artifact_mtime
    assert remaining.read_bytes() == b"Dispatch: 19\n" and len(model.observed) == 8
    def writes_for(rows, name):
        permitted = {r["PluginIntent"]["id"] for r in rows if "PluginIntent" in r
                     and json.loads(r["PluginIntent"]["request"]).get("method") == "write"
                     and name in r["PluginIntent"]["request"]}
        return sum(r.get("PluginDispatch", {}).get("id") in permitted for r in rows)
    assert writes_for(stopped, FILE) == writes_for(tail, REMAINING) == 1
    assert writes_for(tail, FILE) == 0
    private = ("PRIVATE-RESUME-INPUT", "PRIVATE-RESUME-REPLY", "PRIVATE-RESUME-QUESTION")
    assert all(marker not in dumped([peer.posts,peer.notices]) for marker in private)

    await peer.emit("resume-prepare", INITIAL, req="duplicate-original")
    await peer.emit("new-continuation", "/resume " + LATER, req="duplicate-continuation")
    assert answer in await outcome("resume-barrier", "/status")
    assert not {"duplicate-original","duplicate-continuation"}.intersection(peer.posts)
    assert book(old_thread) == resumed and len(model.observed) == 8
    assert not any(
        old_run in r.get("ModelDispatch", {}).get("intent_id","")
        for r in tail
    ), "the old stopped run was dispatched again"

    # Reopen the same actual full-screen conversation through the ordinary user list.
    observer = open_history_tui()
    await observer.wait("Ctrl+J")
    observer.text("/sessions")
    await observer.wait("之前的会话")
    observer.keys("-l", OPEN)
    await observer.select(OPEN)
    await observer.wait(answer)
    normal = api(base, f"/api/ag-ui/chats/tools/{old_thread}?" + urlencode(
        {"navigation":"true", "expected_working_directory":str(project.resolve())}))
    assert (normal["threadId"],normal["runId"]) == (old_thread,after_run)
    assert LOCAL_ACK in dumped(normal["entries"])
    assert len(model.observed) == 8 and book(old_thread) == resumed

    # A fixed HTTP request genuinely reached the second peer but has not returned.
    await peer.emit("outstanding-work", UNKNOWN)
    await peer.wait(lambda: model.errors or len(model.observed) == 9
                    and peer.posts.get("req-outstanding-work"), "peer actually received the outstanding request")
    assert not model.errors
    request_arrived=model.observed[8]["received_ns"]
    _thread, inflight_run = current()
    assert _thread == old_thread and inflight_run != after_run
    await outcome("stop-outstanding", "/stop")
    stopping = control(old_thread,inflight_run)
    assert stopping["stopRequested"] and stopping["unresolvedDispatch"], stopping
    persisted_stop_seen = time.monotonic_ns()
    if stopping["workerActiveHere"]:
        early = await outcome("still-stopping", "/resume " + BLOCKED)
        assert "正在停止" in early and "没有提交" in early, early
        assert len(model.observed) == 9
    model.release.set()
    await peer.wait(lambda: not control(old_thread,inflight_run)["workerActiveHere"], "Stop drains with transport unresolved")
    uncertain = control(old_thread,inflight_run)
    assert uncertain["stopRequested"] and uncertain["unresolvedDispatch"] and not uncertain["resumeEligible"], uncertain
    frozen = book(old_thread)
    refused = await outcome("refused-continuation", "/resume " + BLOCKED)
    assert "未确认" in refused and "没有提交" in refused, refused
    await peer.emit("refused-continuation", "/resume " + BLOCKED, req="duplicate-refused")
    await outcome("refusal-barrier", "/status")
    assert "duplicate-refused" not in peer.posts
    observed_after = book(old_thread)
    if frozen != observed_after or len(model.observed) != 9:
        changes = [list(a) for i,a in enumerate(observed_after)
                   if i >= len(frozen) or frozen[i] != a]
        raise AssertionError(dumped(dict(before=len(frozen), after=len(observed_after),
            changed_records=changes, model_calls=model.observed,
            exact_prefix=observed_after[:len(frozen)] == frozen)))
    assert remaining.read_bytes() == b"Dispatch: 19\n"
    assert all(marker not in dumped([peer.posts,peer.notices]) for marker in private) and not model.errors, model.errors
    old_final = sum(frame["stream"]["finish"] for frame in peer.posts["req-resume-prepare"])
    new_final = sum(frame["stream"]["finish"] for frame in peer.posts["req-new-continuation"])
    assert old_final == new_final == 1
    after_stop = sum(row["received_ns"] > persisted_stop_seen for row in model.observed)
    assert request_arrived < persisted_stop_seen <= model.closed_without_response_ns and after_stop == 0

    return dict(
        old_epoch=settled["epoch"], epoch_advanced_once=True, local_tui_won_epoch=local_wins,
        ordinary_same_thread_new_run=True, public_origin_visible_locally=True,
        old_answer_final_count=old_final, resumed_answer_final_count=new_final,
        original_write_dispatches=1, remaining_write_dispatches=1,
        old_same_artifact_sha256=hashlib.sha256(BYTES).hexdigest(), old_artifact_unchanged=True,
        remaining_artifact_sha256=hashlib.sha256(remaining.read_bytes()).hexdigest(),
        remaining_effect_from_real_read=True, unsettled_stop_rejected_without_dispatch=stopping["workerActiveHere"],
        unknown_execution_refused=True, original_inbox_redeliveries_new_requests=0,
        cold_client_read_new_requests=0, old_run_receipts_and_epoch_unchanged_on_read=True,
        wrong_owner_refused=True, private_originals_appeared_on_wire=False,
        physical_requests_after_persisted_stop=after_stop,
        old_http_received_then_persisted_stop_then_peer_closed_without_response=True,
        original_negative_request_retained_unconfirmed=True,
        model_requests_before_resume=5, model_requests_after_resume=8, model_requests_after_unconfirmed_refusal=9,
    )
