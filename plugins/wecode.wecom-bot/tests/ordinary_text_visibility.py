"""Installed owner-bound text: genuine local SSE is not a public reply in flight."""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
import re
import tempfile
import threading
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, sha, write
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import accepted, choose, close_private_windows

PRELUDE = "合成工具轮尚未结束。"
REASONING = "synthetic-internal-reasoning"
NAME = "stream-fixture.txt"
ORIGINAL = "synthetic ordinary workspace row 73"
PARTS = ("已读取合成原件，", "本轮已核对一行。")
FINAL = "".join(PARTS)
EVENT = "ordinary-text-observation"
PHASES = {"WeCode 正在处理…", "WeCode 正在等待模型回复…", "WeCode 正在使用工具…"}
LOCAL = build_opener(ProxyHandler({}))


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


class FixedStream(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def chunk(self, call, delta, finish=None):
        body = {"id": f"synthetic-model-{call}", "object": "chat.completion.chunk",
                "created": 0, "model": "stock-counter",
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
        self.wfile.write(("data: " + dumped(body) + "\n\n").encode())
        self.wfile.flush()

    def wait_gate(self, gate):
        assert self.server.gates[gate].wait(18), f"no ordinary observation at gate {gate}"

    def do_POST(self):
        model = self.server
        try:
            assert self.path == "/v1/chat/completions"
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert request.get("stream") is True
            tools = {item["function"]["name"] for item in request["tools"]}
            assert "read" in tools and "inventory_count" not in tools
            call = len(model.calls) + 1
            model.calls.append({"ordinal":call, "requestedStream":True, "offeredOrdinaryRead":True})
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            if call == 1:
                self.chunk(call, {"role":"assistant","reasoning_content":REASONING})
                self.chunk(call, {"content":PRELUDE})
                self.wait_gate(0)
                self.chunk(call, {"tool_calls":[{"index":0,"id":"fixture-read","type":"function",
                    "function":{"name":"read","arguments":dumped({"path":NAME})}}]})
                self.chunk(call, {}, "tool_calls")
            else:
                assert call == 2
                receipts = [row for row in request["messages"] if row["role"] == "tool"]
                assert len(receipts) == 1 and ORIGINAL in dumped(receipts)
                model.calls[-1]["sawRealReadResult"] = True
                self.chunk(call, {"role":"assistant","content":PARTS[0]})
                self.wait_gate(1)
                self.chunk(call, {"content":PARTS[1]})
                self.wait_gate(2)
                self.chunk(call, {}, "stop")
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            model.finished.append(call)
        except Exception as error:
            model.errors.append(repr(error))


def read_snapshot(base, thread, run):
    assert re.fullmatch(r"channel-[0-9a-f]{64}", thread) and re.fullmatch(r"ch-run-[0-9a-f]{64}", run)
    path = f"/api/ag-ui/threads/{thread}/runs/{run}/events"
    request = Request(base + path, headers={"x-wecode-event-mode":"tools","x-wecode-local-request":"1"})
    with LOCAL.open(request, timeout=2) as response:
        assert response.headers["Content-Type"].startswith("text/event-stream")
        assert response.headers["X-WeCode-Replay-Mode"] == "snapshot"
        complete = response.headers.get("X-WeCode-Stream-Complete") == "true"
        raw = response.read()
    data = [json.loads(row[6:]) for row in raw.decode().splitlines() if row.startswith("data: ")]
    sections = {}
    for item in data:
        if item["type"] == "TEXT_MESSAGE_CONTENT":
            sections.setdefault(item["messageId"], []).append(item["delta"])
    return raw, data, list(sections.values()), complete


async def exercise(root, opts):
    home, project = root / "home", root / "ordinary-window"
    home.mkdir()
    project.mkdir()
    (project / NAME).write_text(ORIGINAL + "\n", encoding="utf-8")
    env = {k:v for k,v in os.environ.items() if k in {"PATH","LANG","TMPDIR","LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    peer = Synthetic()
    wire = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FixedStream)
    model.calls, model.finished, model.errors = [], [], []
    model.gates = [threading.Event() for _ in range(3)]
    worker = threading.Thread(target=model.serve_forever, daemon=True)
    worker.start()
    tui = None
    started = False
    try:
        socket_port = wire.sockets[0].getsockname()[1]
        app, profile, daemon, seal, base = binary_setup(root, opts.fixture_bin, opts.launcher,
                                                       model, socket_port, env, seed=False)
        assert app == opts.launcher.parent / "wecode-app"
        assert project.resolve() != daemon.resolve() and not (daemon / NAME).exists()
        config = json.loads(profile.read_bytes())
        provider, = config["providers"].values()
        assert provider["credential_source"] == "none"
        assert provider["base_url"] == f"http://127.0.0.1:{model.server_port}/v1"
        provider["stream"] = True
        write(profile, config)
        tui = Tui(root, opts.launcher, profile, env, cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        catalogue = root / "packages" / ".wecode-managed-v1" / "data-v1"
        state, = (p for p in catalogue.iterdir() if p.is_dir())
        settings = state / "settings.json"
        write(settings, dict(version=1, bot_id=BOT, secret=DUMMY, private_user=MEMBER,
                             notify_completion=True, fixture_peer=f"127.0.0.1:{socket_port}"))
        settings.chmod(0o600)
        await tui.wait(label(BOT, legacy=True))
        await choose(tui, project)
        assert [(row[0],row[1]) for row in accepted(root)] == [(PKG,str(project.resolve()))]
        api(base, "/api/tasks", {"instance":"local","task":"ordinary-text-fixture"})
        seq = 0

        def manage(operation):
            nonlocal seq
            seq += 1
            value = api(base, "/api/tasks/local/ordinary-text-fixture/commands",
                {"id":f"text-observation-{seq}","name":PKG+"::wecom-bot."+operation,"input":{}})
            assert value["status"] == "succeeded", operation
            return value["value"]

        started = True
        assert manage("start")["start_requested"]
        await peer.wait(lambda: peer.auths == 1 and peer.active is not None, "real synthetic author subscribe")
        callback = await peer.emit(EVENT, "Read the approved synthetic fixture from this workspace.")
        await peer.wait(lambda: peer.posts.get(callback), "ordinary phase reply")
        session, = manage("status")["sessions"]
        assert session["mode"] == "tools"
        thread, run = session["threadId"], session["runId"]

        stages = []
        for index, (name, expected) in enumerate((
            ("intermediate", [[PRELUDE]]), ("final-prefix", [[PRELUDE],[PARTS[0]]]),
            ("final-both-unsettled", [[PRELUDE],list(PARTS)]),
        )):
            deadline = time.monotonic() + 9
            while True:
                raw, events, sections, complete = await asyncio.to_thread(read_snapshot, base, thread, run)
                if sections == expected:
                    break
                assert not model.errors and time.monotonic() < deadline, (name, sections, model.errors)
                await asyncio.sleep(.05)
            if index == 2:
                # Exercise the author's real running observation, not just a window
                # too short for its normal poll to see the second fragment.
                await peer.wait(lambda: any(
                    frame["stream"]["content"] == "WeCode 正在等待模型回复…"
                    for frame in peer.posts[callback]), "live model phase on the same original callback", 7)
                raw, events, sections, complete = await asyncio.to_thread(read_snapshot, base, thread, run)
                assert sections == expected
            assert not complete and not any(item["type"] in {"RUN_FINISHED","RUN_ERROR"} for item in events)
            assert model.finished == ([1] if index else [])
            frames = [item["stream"] for item in peer.posts[callback]]
            assert frames and all(not item["finish"] and item["content"] in PHASES for item in frames)
            assert len({item["id"] for item in frames}) == 1
            (opts.proof / (name + ".sse")).write_bytes(raw)
            stages.append({"stage":name,"finishedModelResponses":list(model.finished),
                "localTextDeltas":sections,"localRunComplete":complete,"localSseSha256":digest(raw),
                "peerFrames":[{"finish":False,"content":item["content"]} for item in frames]})
            model.gates[index].set()

        final = (await peer.result(EVENT))["stream"]
        assert final["finish"] is True and final["content"] == FINAL
        frames = [item["stream"] for item in peer.posts[callback]]
        assert [item for item in frames if item["finish"]] == [final]
        assert len({item["id"] for item in frames}) == 1
        assert list(peer.posts) == [callback] and not peer.notices and not peer.error
        assert not any(s in dumped(peer.posts) for s in (PRELUDE,REASONING,NAME,ORIGINAL))
        assert model.finished == [1,2] and len(model.calls) == 2 and not model.errors
        raw, items, sections, complete = await asyncio.to_thread(read_snapshot, base, thread, run)
        assert complete and sections == [[PRELUDE],list(PARTS)]
        assert sum(item["type"] == "RUN_FINISHED" for item in items) == 1
        (opts.proof / "final.sse").write_bytes(raw)
        # Independent owner read of existing runtime facts, never input to author delivery.
        records = api(base, "/api/tasks/ag-ui-tools/" + thread)["records"]
        write(opts.proof / "local-owned-facts.json", records)
        write(opts.proof / "peer-frames.json", peer.posts)
        for kind, count in (("ChannelInputV1",1),("AgUiInputSubmission",1),
                            ("ModelIntent",2),("ModelDispatch",2),("ModelResult",2),
                            ("PluginDispatch",1),("PluginResult",1)):
            assert sum(kind in record for record in records) == count, kind
        owner, = (record["ChannelInputV1"] for record in records if "ChannelInputV1" in record)
        assert owner["run_id"] == run
        dispatch, = (record["PluginDispatch"] for record in records if "PluginDispatch" in record)
        tool, = (record["PluginResult"] for record in records if "PluginResult" in record)
        assert tool["id"] == dispatch["id"]
        outcome = json.loads(tool["outcome"])
        assert outcome["status"] == "succeeded" and ORIGINAL in outcome["value"]["text"]
        tool_event, = (event for event in items if event["type"] == "TOOL_CALL_RESULT")
        assert json.loads(tool_event["content"]) == outcome
        reasoning, = (event for event in items if event["type"] == "REASONING_CONTENT")
        assert reasoning["delta"] == REASONING
        recorded = [record["ModelResult"] for record in records if "ModelResult" in record]
        assert FINAL in dumped(recorded[-1]) and PRELUDE not in dumped(recorded[-1])
        manage("stop")
        await peer.wait(lambda: peer.active is None, "only the isolated synthetic author stopped")
        started = False
        return {"installedSeal":seal,"appSha256":sha(app),"launcherSha256":sha(opts.launcher),
            "authorFixtureSha256":sha(opts.fixture_bin),"fixedModelRequests":model.calls,
            "beforeTerminal":stages,"afterTerminal":{"localSseSha256":digest(raw),
                "localSseComplete":complete,"finalBodySha256":digest(FINAL.encode()),
                "bodyBytes":len(FINAL.encode()),"wireFinalCount":1,"frames":len(frames)},
            "peerSubscriptions":peer.auths,"callbackCount":len(peer.posts),"sameCallbackAndStream":True,
            "intermediateReasoningArgsOrToolOutputOnWire":False,"modelResultCount":len(recorded),
            "managedOriginalInputs":1,"ordinaryReadWithMatchedDispatchAndResult":1,
            "packageStopped":True,"realWeCom":False,"realModel":False,"proactiveMessages":len(peer.notices)}
    finally:
        for gate in model.gates:
            gate.set()
        try:
            if started:
                manage("stop")
        finally:
            try:
                if tui:
                    await close_private_windows([tui], base)
            finally:
                wire.close()
                await wire.wait_closed()
                await asyncio.to_thread(model.shutdown)
                model.server_close()
                worker.join(timeout=3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", type=Path, required=True)
    parser.add_argument("--fixture-bin", type=Path, required=True)
    parser.add_argument("--proof", type=Path, required=True)
    opts = parser.parse_args()
    opts.launcher = opts.launcher.resolve(strict=True)
    opts.fixture_bin = opts.fixture_bin.resolve(strict=True)
    assert opts.launcher.name == "wecode"
    os.umask(0o077)
    opts.proof.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(prefix="wecode-ordinary-reply-") as stage:
        report = asyncio.run(asyncio.wait_for(exercise(Path(stage).resolve(),opts),120))
    write(opts.proof / "summary.json", report)
    print(dumped(report))
