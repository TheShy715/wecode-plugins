"""Installed host + independent managed author + two synthetic recipient sockets.

The positive WebSocket observation concerns explicit native-channel delivery, not
the visible send control (covered by the subsequent TUI/Web journey). No real
WeCom settings, recipients, external I/O, release or model is used.
"""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
import re
import subprocess
import tempfile
import threading
import uuid
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from installed import confirm_seeded_connections, management_input
from installed import BOT, DUMMY, MEMBER, PKG, api, binary_setup, dumped, sha, write
from native_panel import Tui, open_plugins
from operator_delivery_peer import OperatorPeer
from owner_workspace_ui import accepted, close_private_windows


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        text = next(row["content"] for row in reversed(request["messages"]) if row["role"] == "user")
        self.server.requests.append(request)
        assert isinstance(text, str)
        reply = dumped({"id": "synthetic-ordinary", "choices": [{
            "index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": "Verified: " + text}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)


def bot_key(bot):
    h = hashlib.sha256()
    for part in (b"bot", bot.encode()):
        h.update(len(part).to_bytes(8, "big"))
        h.update(part)
    return "wb-bot-" + h.hexdigest()


def seed(data, bot, recipient, port, name):
    slot = data / "bots" / bot_key(bot)
    slot.mkdir(mode=0o700)
    settings = slot / "settings.json"
    write(settings, dict(version=1, bot_id=bot, secret=DUMMY, private_user=recipient,
                         notify_completion=True, fixture_peer=f"127.0.0.1:{port}"))
    settings.chmod(0o600)
    write(slot / "name.json", name)


async def bind(tui, name):
    await tui.select("添加机器人")
    await tui.wait("4  已配对机器人")
    tui.text("4")
    screen = await tui.wait("选择机器人")
    match = re.search(r"^\s*(\d+)\s+" + re.escape(name) + r" ·", screen, re.M)
    assert match, "could not select the displayed synthetic owner"
    tui.text(match[1])
    await tui.wait("已结束本机设置")


def local(base, path, body=None):
    req = Request(base + path, None if body is None else dumped(body).encode(),
                  headers={"Content-Type": "application/json", "x-wecode-local-request": "1"})
    try:
        with build_opener(ProxyHandler({})).open(req, timeout=18) as r:
            return r.status, json.load(r)
    except HTTPError as e:
        with e:
            return e.code, None


async def exercise(root, opts):
    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "LANG", "LC_ALL", "TMPDIR") if key in os.environ}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    launcher = Path(json.loads(subprocess.check_output([opts.launcher, "plugin-kit"], env=env))["app"]).parent / "wecode"
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
    model.requests = []
    threading.Thread(target=model.serve_forever, daemon=True).start()
    fixtures = ((BOT, MEMBER, "Fixture A"), ("fixture.bot-b", "fixture.owner-b", "Fixture B"))
    a, b = (OperatorPeer(bot=bot, recipient=owner) for bot, owner, _ in fixtures)
    pairs = (a, b)
    listeners = [await asyncio.start_server(peer.conn, "127.0.0.1", 0) for peer in pairs]
    windows, active = [], set()
    try:
        app, profile, work, seal, base = binary_setup(root, opts.fixture_bin, launcher, model, 0, env, seed=False)
        project = root / "paired-project"
        project.mkdir()
        tui = Tui(root, launcher, profile, env, cwd=project)
        windows.append(tui)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        data, = (p for p in (root / "packages" / ".wecode-managed-v1" / "data-v1").iterdir() if p.is_dir())
        (data / "bots").mkdir(mode=0o700)
        for (bot, owner, name), listener in zip(fixtures, listeners, strict=True):
            seed(data, bot, owner, listener.sockets[0].getsockname()[1], name)
        for _, _, name in fixtures:
            await tui.wait(name)
            await bind(tui, name)
        grants = accepted(root)
        assert len(grants) == 2 and all(grant[1] == str(project) for grant in grants)
        assert len({grant[2] for grant in grants}) == 2
        api(base, "/api/tasks", {"instance": "local", "task": "two-bot-operator-test"})

        confirm_seeded_connections(base, "two-bot-operator-test")
        async def manage(op, bot):
            def command(operation, fields=None):
                result = api(base, "/api/tasks/local/two-bot-operator-test/commands",
                             {"id": str(uuid.uuid4()), "name": PKG + "::wecom-bot." + operation,
                              "input": fields or {}})
                assert result["status"] == "succeeded", (operation, result)
                return result["value"]
            return await asyncio.to_thread(
                lambda: command(op, management_input(command, op, bot_key(bot)))
            )

        for (bot, _, _), peer in zip(fixtures, pairs, strict=True):
            assert (await manage("start", bot))["start_requested"]
            active.add(bot)
            await peer.wait(lambda: peer.active is not None, "actual supervised subscription")
        for (bot, owner, _), peer in zip(fixtures, pairs, strict=True):
            await peer.emit("original", bot, sender=owner)
            assert (await peer.result("original"))["stream"]["content"] == "Verified: " + bot
        sessions = [await manage("status", bot) for bot, _, _ in fixtures]
        thread_a, thread_b = [view["sessions"][0]["threadId"] for view in sessions]
        assert thread_a != thread_b and all(s["sessions"][0]["mode"] == "tools" for s in sessions)

        def path(thread, operation=None):
            base_path = f"/api/ag-ui/chats/tools/{thread}/channel-delivery"
            return base_path if operation is None else base_path + "/" + operation

        async def talk(thread, body=None, operation=None):
            return await asyncio.to_thread(local, base, path(thread, operation), body)

        async def view(thread, previous=None):
            for _ in range(100):
                status, result = await talk(thread)
                assert status == 200
                if result and isinstance(result.get("destination"), str) and result["destination"] != previous:
                    return result
                await asyncio.sleep(.1)
            raise AssertionError("No new destination for the actual paired conversation")

        save_a, save_b = await view(thread_a), await view(thread_b)
        assert save_a["label"] == "Fixture A · 已绑定本人私聊"
        assert save_b["label"] == "Fixture B · 已绑定本人私聊"
        assert save_a["destination"] != save_b["destination"]
        # A normal native turn in the original thread still does not transmit.
        await tui.select("Fixture A", key="Tab")
        await tui.select("私聊")
        await tui.wait("Verified: " + BOT)
        before = [len(peer.notices) for peer in pairs]
        tui.text("PRIVATE-LOCAL-UI-WITNESS")
        await tui.wait("Verified: PRIVATE-LOCAL-UI-WITNESS")
        assert [len(peer.notices) for peer in pairs] == before == [0, 0]
        assert len(model.requests) == 3

        if opts.ui_probe:
            from ordinary_operator_ui import journey
            return dict(app_sha256=sha(app), author_sha256=sha(opts.fixture_bin), installed_seal=seal,
                        **(await journey(root, opts, tui, base, "Verified: " + BOT, a, b, model)))

        text_a, text_b = "  发给原私聊 🪶\n组合 e\u0301（保留空格）  ", "另一个机器人单独发送"
        out_a = dict(operation=str(uuid.uuid4()), destination=save_a["destination"], text=text_a)
        assert (await talk(thread_b, out_a))[0] == 409
        hold = a.permit(text_a, ack="hold")
        ack = asyncio.create_task(talk(thread_a, out_a))
        await a.wait_received(hold)
        assert not ack.done() and not hold.ack_written
        hold.release.set()
        assert await ack == (200, {"operation":out_a["operation"], "delivery":"confirmed"})
        assert await talk(thread_a, out_a) == (200, {"operation":out_a["operation"], "delivery":"confirmed"})
        assert (await talk(thread_a, dict(out_a, text="changed bytes")))[0] == 409
        assert [len(peer.notices) for peer in pairs] == [1, 0]

        out_b = dict(operation=str(uuid.uuid4()), destination=save_b["destination"], text=text_b)
        expected_b = b.permit(text_b)
        assert (await talk(thread_b, out_b))[1]["delivery"] == "confirmed"
        assert expected_b.ack_written and len(b.notices) == 1
        denied_text = "确定被对端拒绝"
        rejected = b.permit(denied_text, ack="reject")
        bad_ack = dict(out_b, operation=str(uuid.uuid4()), text=denied_text)
        assert (await talk(thread_b, bad_ack))[1]["delivery"] == "rejected"
        assert rejected.ack_written and len(a.notices) == 1

        loss_text = "收到帧但不回 ACK"
        to_lose = dict(out_a, operation=str(uuid.uuid4()), text=loss_text)
        lost = a.permit(loss_text, ack="drop")
        auths = a.auths
        lost_reply = asyncio.create_task(talk(thread_a, to_lose))
        await a.wait_received(lost)
        assert not lost.ack_written
        assert await lost_reply == (200, {"operation":to_lose["operation"], "delivery":"unknown"})
        await a.wait(lambda: a.auths > auths and a.active is not None, "recover original socket")
        new_view = await view(thread_a, save_a["destination"])
        assert (await talk(thread_a, dict(out_a, operation=str(uuid.uuid4()))))[0] == 409
        assert await talk(thread_a, to_lose) == (200, {"operation":to_lose["operation"], "delivery":"unknown"})
        assert new_view["label"] == save_a["label"] and len(a.notices) == 2

        # Stop A after the actual wire effect and before the ACK. A records
        # uncertainty without retiring B's supervised connection.
        stop_text = "停止时仍等待原 ACK"
        during_stop = dict(out_a, operation=str(uuid.uuid4()), destination=new_view["destination"], text=stop_text)
        stopped_ack = a.permit(stop_text, ack="hold")
        stop_reply = asyncio.create_task(talk(thread_a, during_stop))
        await a.wait_received(stopped_ack)
        assert (await manage("stop", BOT))["background_disabled"]
        assert await asyncio.wait_for(stop_reply, 3) == (
            200, {"operation":during_stop["operation"], "delivery":"unknown"})
        stopped_ack.release.set()
        active.remove(BOT)
        await a.wait(lambda: a.active is None, "stopped Bot A disconnected")
        assert b.active is not None
        await b.emit("after-a-stop", "B still running", sender=fixtures[1][1])
        assert (await b.result("after-a-stop"))["stream"]["content"] == "Verified: B still running"
        assert "PRIVATE-LOCAL-UI-WITNESS" not in dumped(model.requests[-1])
        assert len(model.requests) == 4

        # Cold start the same isolated App without re-enabling or resending.
        assert (await manage("stop", fixtures[1][0]))["background_disabled"]
        active.clear()
        await b.wait(lambda: b.active is None, "last Bot stopped")
        await close_private_windows(windows, base)
        windows.clear()
        cold = Tui(root, launcher, profile, env, "cold.sock", cwd=project)
        windows.append(cold)
        await cold.wait("Ctrl+J")
        await open_plugins(cold)
        await cold.select("Fixture A", key="Tab")
        await cold.select("私聊")
        await cold.wait("Verified: " + BOT)
        for operation, status in ((out_a, "confirmed"), (to_lose, "unknown"), (during_stop, "unknown")):
            expect = (200, {"operation":operation["operation"], "delivery":status})
            assert await talk(thread_a, operation=operation["operation"]) == expect
            assert await talk(thread_a, operation) == expect
        assert len(model.requests) == 4 and [len(peer.notices) for peer in pairs] == [3, 2]
        for peer in pairs:
            peer.assert_drained()
        return dict(app_sha256=sha(app), author_sha256=sha(opts.fixture_bin), installed_seal=seal,
                    two_owner_bindings=True, private_native_input_outbound=0,
                    exact_confirmed=2, explicit_rejected=1, received_but_unconfirmed=2,
                    duplicate_or_wrong_scope_extra_sends=0, cold_read_extra_model_requests=0,
                    original_model_requests=4, bot_a_stopped_bot_b_passive_reply=True,
                    real_wecom=False, real_model=False)
    finally:
        for bot in list(active):
            try:
                await manage("stop", bot)
            except (OSError, AssertionError):
                pass
        if windows:
            await close_private_windows(windows, base)
        for listener in listeners:
            listener.close()
            await listener.wait_closed()
        model.shutdown()
        model.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", type=Path, required=True)
    parser.add_argument("--fixture-bin", type=Path, required=True)
    parser.add_argument("--ui-probe", type=Path, help="Drive installed TUI and Chrome instead of repeating transport cases")
    parser.add_argument("--artifacts", type=Path, help="Optional directory for only the synthetic UI renders")
    parser.add_argument("--verify-refined", action="store_true",
                        help="Also require only the focused editor's submit hint and a secondary Close button")
    args = parser.parse_args()
    args.fixture_bin = args.fixture_bin.resolve(strict=True)
    args.launcher = args.launcher.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-operator-delivery-") as temp:
        result = asyncio.run(asyncio.wait_for(exercise(Path(temp).resolve(), args), 210))
    print(json.dumps(result, ensure_ascii=False))
