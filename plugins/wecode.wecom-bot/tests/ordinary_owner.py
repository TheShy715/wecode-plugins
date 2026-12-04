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

from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, sha, write
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import accepted, choose, close_private_windows

QUERY = "Read owner-probe.txt"
FOLLOW = "Which file did you just read?"


class FixedModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = request["messages"]
        user = next(message["content"] for message in reversed(messages) if message["role"] == "user")
        tools = {tool["function"]["name"] for tool in request.get("tools", [])}
        self.server.requests.append((user, tools))
        if user == QUERY and messages[-1]["role"] != "tool":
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
                original, = (m["content"] for m in messages if m["role"] == "user" and m["content"] == QUERY)
                assert any(m["role"] == "assistant" and "Verified OWNER-PROJECT-" in dumped(m.get("content"))
                           for m in messages)
                text = original.removeprefix("Read ")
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
    started = False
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
        await tui.wait(label(BOT))
        await choose(tui, project)
        assert accepted(root)[0][1] == str(project.resolve())
        api(base, "/api/tasks", {"instance":"local","task":"bot-management"})
        def command(op):
            response = api(base, "/api/tasks/local/bot-management/commands",
                {"id":"ordinary-owner-"+op,"name":PKG+"::wecom-bot."+op,"input":{}})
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
        await peer.emit("more", FOLLOW)
        second = await peer.result("more")
        assert second["stream"]["content"] == "owner-probe.txt"
        await peer.emit("more", FOLLOW, req="duplicate")
        await peer.emit("barrier", "/status")
        await peer.result("barrier")
        assert len(model.requests) == 3 and "req-wrong" not in peer.posts and "duplicate" not in peer.posts
        session, = command("status")["sessions"]
        assert session["mode"] == "tools" and session["threadId"] and session["runId"]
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
        await tui.select(label(BOT))
        await tui.select("私聊")
        await tui.wait("Verified "+marker)
        assert len(model.requests) == 3
        command("stop")
        await peer.wait(lambda: peer.active is None,"owner connection stopped")
        started = False
        return dict(installed_package=seal, macos_app_sha256=sha(app), ordinary_tools=True,
                    foreground_project_read=True, second_request_used_original_context=True,
                    original_project_verified_by_history=True, original_conversation_opened_in_tui=True,
                    ingress_model_requests=3, duplicate_extra_requests=0, unauthorized_replies=0,
                    first_working_reply_ms=working_ms, working_and_final_on_same_stream=True,
                    real_wecom=False, real_model=False)
    finally:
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
    options = parser.parse_args()
    options.fixture_bin = options.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-ordinary-owner-") as scratch:
        result = asyncio.run(asyncio.wait_for(check(Path(scratch).resolve(), options), 125))
    print(json.dumps(result,ensure_ascii=False))
