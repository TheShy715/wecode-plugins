"""Installed host + actual managed WeCom plugin on loopback only.

A pre-existing synthetic owner is bound through the real TUI. File reads go
through the ordinary workspace tool. The fixed model must see the real receipt
before constructing the answer. No commercial account, real model or public release.
"""
import argparse
import asyncio
import http.server
import json
import os
import re
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlencode

from installed import confirm_seeded_connections, management_input
from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, sha, write
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import accepted, choose, close_private_windows

QUERY = "Read owner-probe.txt"
FOLLOW = "Which file did you just read?"
PUBLIC_FOLLOW_PREFIX = "Previous file was "
LOCAL_QUERY = "Only here: read local-probe.txt PRIVATE-LOCAL-INPUT"
LOCAL_TOOL = "PRIVATE-LOCAL-TOOL-OUTPUT"
LOCAL_ANSWER = "PRIVATE-LOCAL-ANSWER"


def input_has_source(lines, label, text):
    # Live input bands have a heading; a settled run may already have
    # reopened the native saved transcript, where label and body share one line.
    return any(row.strip() == f"{label}：{text}" or
               (row.strip() == label and i + 1 < len(lines) and lines[i+1].strip() == text)
               for i, row in enumerate(lines))


class FixedModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = request["messages"]
        user = next(message["content"] for message in reversed(messages) if message["role"] == "user")
        tools = {tool["function"]["name"] for tool in request.get("tools", [])}
        self.server.requests.append((user, tools))
        if user == LOCAL_QUERY:
            assert "read" in tools
            if messages[-1]["role"] != "tool":
                message = {"role": "assistant", "tool_calls": [{"id": "local-read",
                    "type": "function", "function": {"name": "read",
                    "arguments": dumped({"path": "local-probe.txt"})}}]}
                finish = "tool_calls"
            else:
                assert LOCAL_TOOL in dumped(messages[-1]["content"])
                message = {"role": "assistant", "content": LOCAL_ANSWER}
                finish = "stop"
        elif user == QUERY and messages[-1]["role"] != "tool":
            assert "read" in tools and "inventory_count" not in tools
            self.server.first_model_entered.set()
            assert self.server.reply_to_first_model.wait(timeout=12), "test failed to release the fixed model"
            message = {"role":"assistant","tool_calls":[{"id":"owner-read-1","type":"function",
                "function":{"name":"read","arguments":dumped({"path":"owner-probe.txt"})}}]}
            finish = "tool_calls"
        else:
            if user == QUERY:
                # Derive the answer from the actual tool receipt; never use a model-side expected marker.
                marker = re.search(r"OWNER-PROJECT-[a-z0-9]+", dumped(messages[-1]["content"]))
                assert marker is not None, "not the project bound from the foreground terminal"
                text = "Verified " + marker.group()
            else:
                assert user == FOLLOW
                raw = dumped(request)
                assert all(marker not in raw for marker in
                           ("PRIVATE-LOCAL-INPUT", LOCAL_TOOL, LOCAL_ANSWER, "local-probe.txt")), raw
                original, = (m["content"] for m in messages if m["role"] == "user" and m["content"] == QUERY)
                assert any(m["role"] == "assistant" and "Verified OWNER-PROJECT-" in dumped(m.get("content"))
                           for m in messages)
                text = PUBLIC_FOLLOW_PREFIX + original.removeprefix("Read ") + "."
            message = {"role":"assistant","content":text}
            finish = "stop"
        data = dumped({"id":"fixed","choices":[{"index":0,"message":message,"finish_reason":finish}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


async def check(root, options):
    home = root / "home"
    home.mkdir()
    project = root / "foreground-owner"
    project.mkdir()
    marker = "OWNER-PROJECT-" + os.urandom(5).hex()
    (project / "owner-probe.txt").write_text(marker + "\n")
    (project / "local-probe.txt").write_text(LOCAL_TOOL + "\n")
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "LANG", "TMPDIR", "LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    kit = json.loads(subprocess.check_output([options.launcher, "plugin-kit"], env=env))
    launcher = Path(kit["app"]).parent / "wecode"
    model = http.server.ThreadingHTTPServer(("127.0.0.1",0), FixedModel)
    model.requests = []
    model.first_model_entered = threading.Event()
    model.reply_to_first_model = threading.Event()
    threading.Thread(target=model.serve_forever, daemon=True).start()
    peer = Synthetic()
    wire = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    tui = None
    browser = None
    started = False

    async def check_tui_source(label, text):
        if options.check_origins:
            # SSE completion can paint before /inputs; wait for THIS body and label,
            # not an identically labelled earlier turn somewhere on the screen.
            until = asyncio.get_running_loop().time() + 12
            while True:
                lines = tui.screen().splitlines()
                if input_has_source(lines, label, text):
                    return
                if asyncio.get_running_loop().time() >= until:
                    if options.artifacts:
                        (options.artifacts / "ordinary-input-origins-tui-failure.txt").write_text(tui.screen())
                    raise AssertionError(f"input did not have its own {label} label; visible input chrome: "
                                         + repr([row for row in lines if label in row or text in row]))
                await asyncio.sleep(.1)

    async def browser_signal(name):
        deadline = asyncio.get_running_loop().time() + 35
        while not (root / name).exists():
            assert browser.returncode is None, (
                await browser.communicate())[1].decode(errors="replace")
            assert asyncio.get_running_loop().time() < deadline, name
            await asyncio.sleep(.08)

    try:
        port = wire.sockets[0].getsockname()[1]
        app, profile, daemon, seal, base = binary_setup(root, options.fixture_bin, launcher, model, port, env, seed=False)
        (daemon / "owner-probe.txt").write_text("WRONG DAEMON PROJECT\n")
        tui = Tui(root, launcher, profile, env, cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        base_data = root/"packages"/".wecode-managed-v1"/"data-v1"
        state, = [path for path in base_data.iterdir() if path.is_dir()]
        settings = state/"settings.json"
        write(settings, dict(version=1,bot_id=BOT,secret=DUMMY,private_user=MEMBER,
                            notify_completion=True,fixture_peer=f"127.0.0.1:{port}"))
        settings.chmod(0o600)
        await tui.wait(label(BOT, legacy=True))
        await choose(tui, project)
        assert accepted(root)[0][1] == str(project.resolve())
        api(base, "/api/tasks", {"instance":"local","task":"bot-management"})
        confirm_seeded_connections(base, "bot-management")
        command_sequence = 0

        def command(op):
            nonlocal command_sequence
            command_sequence += 1
            response = api(base, "/api/tasks/local/bot-management/commands",
                {"id":f"ordinary-owner-{op}-{command_sequence}","name":PKG+"::wecom-bot."+op,"input":management_input(command,op)})
            assert response["status"] == "succeeded", (op,response)
            return response["value"]
        started = True
        assert command("start")["start_requested"]
        await peer.wait(lambda: peer.active is not None,"supervised owner subscription")
        await peer.emit("wrong", QUERY, sender="unpaired-user")
        sent_at = time.monotonic()
        await peer.emit("first", QUERY)
        await peer.wait(model.first_model_entered.is_set, "ordinary fixed model entered")
        await peer.wait(lambda: peer.posts.get("req-first"), "progress while ordinary model is held", 4)
        working_ms = round((time.monotonic() - sent_at) * 1000)
        opened, = peer.posts["req-first"]
        assert opened["stream"]["finish"] is False and "正在处理" in opened["stream"]["content"]
        model.reply_to_first_model.set()
        first = await peer.result("first")
        assert peer.posts["req-first"] == [opened, first]
        assert first["stream"] == {"id": opened["stream"]["id"], "finish": True,
                                   "content": "Verified " + marker}
        first_session, = command("status")["sessions"]
        if options.browser_probe:
            spec = root / "web-fixture.json"
            write(spec, dict(base=base, fixture="ordinary-owner-alternation-v1", sync=str(root),
                             firstReply="Verified " + marker, localReply=LOCAL_ANSWER,
                             inputOrigins=[QUERY, LOCAL_QUERY, FOLLOW] if options.check_origins else None,
                             finalReply=PUBLIC_FOLLOW_PREFIX + "owner-probe.txt.",
                             artifacts=str(options.artifacts) if options.artifacts else None))
            browser = await asyncio.create_subprocess_exec(
                "node", str(options.browser_probe), str(spec),
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            await browser_signal("browser-ready")
        if options.alternation:
            # Run the real local tools turn in the original conversation and wait for
            # settlement before trying another channel turn. No direct ledger writes.
            await tui.select(label(BOT, legacy=True), key="Tab")
            if options.artifacts:
                (options.artifacts / "ordinary-management-tui.txt").write_text(tui.screen())
            await tui.select("私聊")
            await tui.wait("Verified " + marker)
            await check_tui_source("来自外部聊天", QUERY)
            frames = {key: len(value) for key, value in peer.posts.items()}
            notices = len(peer.notices)
            tui.text(LOCAL_QUERY)
            await tui.wait(LOCAL_ANSWER)
            await check_tui_source("WeCode 续问 · 不回传", LOCAL_QUERY)
            assert {key: len(value) for key, value in peer.posts.items()} == frames
            assert len(peer.notices) == notices
            assert len(model.requests) == 4
            if browser:
                await browser_signal("browser-saw-local")
        expected_requests = 5 if options.alternation else 3
        await peer.emit("more", FOLLOW)
        second = await peer.result("more")
        assert second["stream"]["content"] == PUBLIC_FOLLOW_PREFIX + "owner-probe.txt.", second["stream"]["content"]
        if options.alternation:
            await tui.wait(second["stream"]["content"], limit=20)
            await check_tui_source("来自外部聊天", FOLLOW)
            if options.check_origins and options.artifacts:
                (options.artifacts / "ordinary-input-origins-tui.txt").write_text(tui.screen())
        web = None
        if browser:
            await browser_signal("browser-complete")
            out, error = await browser.communicate()
            assert browser.returncode == 0, error.decode(errors="replace")
            web = json.loads(out)
        await peer.emit("more", FOLLOW, req="duplicate")
        await peer.emit("barrier", "/status")
        await peer.result("barrier")
        assert len(model.requests) == expected_requests and "req-wrong" not in peer.posts and "duplicate" not in peer.posts
        session, = command("status")["sessions"]
        assert session["mode"] == "tools" and session["threadId"] and session["runId"]
        assert session["threadId"] == first_session["threadId"]
        query = urlencode(dict(navigation="true", summary="false", saved_replay="true",
                               terminal_tool_hints="true", tool_batch_links="true",
                               expected_working_directory=str(project.resolve())))
        try:
            saved = api(base, f"/api/ag-ui/chats/tools/{session['threadId']}?{query}")
        except HTTPError as exc:
            detail = json.load(exc)["error"]
            raise AssertionError(f"normal chat history navigation returned HTTP {exc.code}: {detail}") from exc
        assert saved["threadId"] == session["threadId"] and saved["runId"] == session["runId"]
        assert saved["project"]["workingDirectory"] == str(project.resolve())
        assert saved["project"]["matchesCurrent"] is True and saved["savedToolsReplayVersion"] == 1
        if options.check_origins:
            assert [(r["text"], r.get("source")) for r in saved["entries"] if r["kind"]=="user"] == [
                (QUERY, "external"), (LOCAL_QUERY, "local"), (FOLLOW, "external")]
        if options.alternation:
            assert LOCAL_ANSWER in dumped(saved["entries"])
            assert "Verified " + marker in dumped(saved["entries"])
            await open_plugins(tui)
        await tui.select(label(BOT, legacy=True))
        await tui.select("私聊")
        await tui.wait("Verified "+marker)
        assert len(model.requests) == expected_requests
        command("stop")
        await peer.wait(lambda: peer.active is None,"owner connection stopped")
        started = False
        return dict(installed_package=seal, macos_app_sha256=sha(app), ordinary_tools=True,
                    foreground_project_read=True, second_request_used_original_context=True,
                    original_project_verified_by_history=True, original_conversation_opened_in_tui=True,
                    model_requests=expected_requests, local_turn_completed=options.alternation,
                    channel_after_local=options.alternation, private_payload_excluded=options.alternation,
                    existing_tui_followed_latest=options.alternation,
                    native_input_origins=options.check_origins,
                    cold_history_extra_requests=0, duplicate_extra_requests=0, unauthorized_replies=0,
                    first_working_reply_ms=working_ms, working_and_final_on_same_stream=True,
                    web=web, real_wecom=False, real_model=False)
    finally:
        if browser and browser.returncode is None:
            browser.terminate()
            await browser.wait()
        model.reply_to_first_model.set()
        if started:
            try:
                command("stop")
            except (OSError, KeyError, AssertionError):
                pass
        if tui:
            await close_private_windows([tui], base)
        wire.close()
        await wire.wait_closed()
        model.shutdown()
        model.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", default="wecode")
    parser.add_argument("--fixture-bin", type=Path, required=True)
    parser.add_argument("--alternation", action="store_true",
                        help="require a completed local tool turn between channel messages")
    parser.add_argument("--browser-probe", type=Path,
                        help="path to installed-ordinary-follow.mjs in the WeCode checkout")
    parser.add_argument("--check-origins", action="store_true", help="verify the original tools chat identifies each inbound and local input")
    parser.add_argument("--artifacts", type=Path, help="optional screenshot directory for the synthetic journey")
    options = parser.parse_args()
    if options.check_origins and not options.alternation:
        parser.error("--check-origins requires --alternation")
    if options.browser_probe:
        if not options.alternation:
            parser.error("--browser-probe requires --alternation")
        options.browser_probe = options.browser_probe.resolve(strict=True)
    if options.artifacts:
        if not options.browser_probe:
            parser.error("--artifacts requires --browser-probe")
        options.artifacts = options.artifacts.resolve()
        options.artifacts.mkdir(parents=True, exist_ok=True)
    options.fixture_bin = options.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-ordinary-owner-") as scratch:
        result = asyncio.run(asyncio.wait_for(check(Path(scratch).resolve(), options), 185))
    print(json.dumps(result,ensure_ascii=False))
