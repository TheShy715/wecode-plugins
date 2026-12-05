"""Installed private /plugins journey: two real slots, revision-safe confirm and retained names.
Only the remote WeCom peer is synthetic. No model or external service is called.
"""
import argparse
import asyncio
import http.server
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading

from installed import BOT, PKG, Synthetic, api, binary_setup, sha
from native_panel import Tui, config, open_plugins


async def journey(root, opts):
    class NoInference(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            self.server.posts += 1
            self.send_error(503)
        def log_message(self, *_):
            pass
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), NoInference)
    model.posts = 0
    threading.Thread(target=model.serve_forever, daemon=True).start()
    peer = Synthetic("second.fixture.bot")
    listener = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    port = listener.sockets[0].getsockname()[1]
    env = {k: os.environ[k] for k in ("PATH", "TMPDIR", "LANG") if k in os.environ}
    home = root / "home"
    home.mkdir()
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    if opts.theme:
        env["WECODE_TUI_THEME"] = opts.theme
    launcher = Path(json.loads(subprocess.check_output([opts.launcher, "plugin-kit"]))["app"]).parent / "wecode"
    screen, window, native = None, None, None
    states = {}
    closed = False

    def capture(label):
        states[label] = screen.screen()
        # Preserve the actual PTY cell styling, not a hand-drawn approximation.
        # Restore rows using absolute cursor moves to avoid a wrap at the right edge.
        grid = screen.mux("capture-pane","-e","-p","-t","fixture:0.0").splitlines()
        vt = "\x1b[2J"+ "".join(f"\x1b[{row};1H{line}" for row,line in enumerate(grid,1)) +"\x1b[?25l"
        (opts.out / (label+".vt")).write_bytes(vt.encode())
        if opts.native:
            native.shot(opts.out, window, label, opts.theme or "terminal default", label, "Terminal.app attached to isolated live WeCode TUI")

    try:
        app, profile, _, seal, base = binary_setup(root, opts.fixture_bin, launcher, model, port, env, seed=False)
        screen = Tui(root, launcher, profile, env)
        await screen.wait("Ctrl+J")
        await open_plugins(screen)
        await config(screen, root, BOT, port)
        await config(screen, root, peer.bot, port)
        if opts.native:
            sys.path.insert(0, str(opts.native))
            import navigation_visual_native as native
            command = "exec " + shlex.join([shutil.which("tmux"), "-S", str(root/"tty.sock"), "attach-session", "-t", "fixture"])
            window = native.window(command, "Basic", 120, 36)
            await asyncio.sleep(.4)
        await screen.select("机器人 2", key="Tab")
        await screen.wait("等待首次消息")
        await screen.select("启动")
        await peer.wait(lambda: peer.active is not None, "second slot online")
        screen.keys("Escape")
        await screen.wait("Tab 详情")
        for _ in range(90):
            snap = screen.screen()
            if any("机器人 2" in row and "在线" in row for row in snap.splitlines()):
                break
            await asyncio.sleep(.08)
        else:
            raise AssertionError("connect acknowledgement never reached list")
        assert any("机器人 1" in row and "已停止" in row for row in snap.splitlines()), snap
        capture("record-list")
        if opts.check_slot_isolation:
            # Damage only the never-started synthetic slot, while its neighbour is actually online.
            first, = [p for p in root.rglob("settings.json") if json.loads(p.read_bytes()).get("bot_id") == BOT]
            saved = first.read_bytes()
            socket, auths = peer.active, peer.auths
            broken = b"fixture unreadable slot"
            first.write_bytes(broken)
            try:
                rows = api(base, f"/api/instances/local/plugin-management/{PKG}")["rows"]
                assert any(r["status"] == "状态暂不可用" and not r["actions"] for r in rows), rows
                await asyncio.sleep(.4)  # let several actual supervisor ticks observe the damaged slot
                assert peer.active is socket and peer.auths == auths, "unrelated bot reconnected"
                await screen.select("机器人 2", key="Tab")
                await screen.select("停止")
                await peer.wait(lambda: peer.active is None, "healthy sibling can stop")
                await screen.wait("启动")
                await screen.select("启动")
                await peer.wait(lambda: peer.active is not None and peer.auths == auths + 1, "healthy sibling can restart")
                assert first.read_bytes() == broken
                screen.keys("Escape")
                await screen.wait("Tab 详情")
                await screen.wait("在线")
            finally:
                first.write_bytes(saved)
        if window:
            native.geometry(window, (44, 16))
        screen.mux("resize-window", "-t", "fixture:0", "-x", "44", "-y", "16")
        await asyncio.sleep(.25)
        capture("record-list-narrow")
        assert any("机器人 2" in row and "在线" in row for row in states["record-list-narrow"].splitlines())
        if window:
            native.geometry(window, (120, 36))
        screen.mux("resize-window", "-t", "fixture:0", "-x", "120", "-y", "36")
        await screen.select("机器人 2", key="Tab")
        await screen.select("重命名")
        await screen.wait("新名称")
        screen.text("项目助手")
        await screen.wait("项目助手")
        await screen.select("停止")
        await peer.wait(lambda: peer.active is None, "stopped")
        await screen.wait("解绑")
        if opts.check_pairing_selection:
            panel_route = f"/api/instances/local/plugin-management/{PKG}"
            placed = api(base, panel_route)["rows"]
            new_name = "项目助手"
            prior, = [row for row in placed if row["label"] == new_name]
            assert all(action["input"]["connection_ref"] == prior["key"] for action in prior["actions"])
        capture("record-detail")
        await screen.select("解绑")
        await screen.wait("确定解绑吗")
        capture("unbind-confirmation")
        before = [p for p in root.rglob("settings.json")
                  if json.loads(p.read_bytes()).get("bot_id") == peer.bot]
        path, = before
        before_bytes = path.read_bytes()
        first, = [p for p in root.rglob("settings.json") if json.loads(p.read_bytes()).get("bot_id") == BOT]
        first_bytes = first.read_bytes()
        screen.keys("Escape")
        await screen.wait("重命名")
        assert path.read_bytes() == before_bytes
        await screen.select("解绑")
        await screen.wait("确定解绑吗")
        screen.keys("Enter")
        await screen.wait("已解绑")
        assert not path.exists() and first.read_bytes() == first_bytes
        # A retired row clears the old detail and focus in the production TUI.
        # The visible Add action identifies the list even before navigating it.
        retained = await screen.wait("添加机器人")
        assert any("项目助手" in row and "已解绑" in row for row in retained.splitlines()), retained
        assert not any(row.lstrip().startswith("›") for row in retained.splitlines()), retained
        capture("after-unbind")
        assert any("机器人 1" in row and "已停止" in row for row in screen.screen().splitlines())
        pairing = None
        if opts.check_pairing_selection:
            # This is a second normal private setup of the same synthetic ID.
            # The prior inputs are genuine product selections, not secret values or
            # simulated package revisions. Only the current (protected) author runs.
            await config(screen, root, peer.bot, port, display=new_name)
            latest, = [row for row in api(base, panel_route)["rows"] if row["label"] == new_name]
            assert latest["key"] != prior["key"] and latest["status"] == "已停止"
            assert path.is_file() and first.read_bytes() == first_bytes
            observed = (path.parent, first.parent)
            def snapshot():
                kept = ("settings.json", "name.json", "desired.json", "events.sqlite")
                return {base / name: sha(base / name) if (base / name).is_file() else None
                        for base in observed for name in kept}
            before_pair = snapshot()
            subscriptions = peer.auths
            api(base, "/api/tasks", {"instance":"local","task":"pairing-selection"})
            run_command = "/api/tasks/local/pairing-selection/commands"

            def command(op, sequence, fields):
                return api(base, run_command, {"id":f"pairing-{sequence}",
                    "name":f"{PKG}::wecom-bot.manage", "input":{"operation":op, **fields}})

            for i, op in enumerate(("start", "stop", "rename", "unbind")):
                fields = {"connection_ref":prior["key"]}
                if op == "rename":
                    fields["name"] = "过期选择不得改名"
                refused = command(op, i, fields)
                assert refused["status"] == "failed" and "连接已变化" in refused["message"], refused
            bare = command("unbind", 4, {})
            assert bare["status"] == "failed", bare
            assert snapshot() == before_pair
            await screen.select(new_name, key="Tab")
            await screen.select("启动")
            await peer.wait(lambda: peer.active is not None and peer.auths == subscriptions + 1, "current pairing is online")
            await screen.wait("停止")
            connection = peer.active
            replaced_bytes = path.read_bytes()
            desired = path.parent / "desired.json"
            desired_sha = sha(desired)
            # Simulate the former writer's ordinary atomic v1 replacement, never its old
            # management implementation. The exact synthetic JSON remains the same.
            replacement = path.with_name(".fixture-prior-author-settings")
            with replacement.open("xb") as file:
                replacement.chmod(0o600)
                file.write(replaced_bytes)
                file.flush()
                os.fsync(file.fileno())
            os.replace(replacement, path)
            assert path.read_bytes() == replaced_bytes
            legacy, = [row for row in api(base, panel_route)["rows"] if row["label"] == new_name]
            pending, = legacy["actions"]
            assert pending["id"] == "confirm_current" and legacy["status"] == "在线"
            assert legacy["key"] != latest["key"]
            affected = snapshot()
            for i, target in enumerate((latest["key"], legacy["key"]), 5):
                refused = command("stop", i, {"connection_ref": target})
                assert refused["status"] == "failed" and "连接已变化" in refused["message"], refused
            assert snapshot() == affected and peer.active is connection
            await screen.wait("添加机器人")
            await screen.select(new_name, key="Tab")
            await screen.select("确认现有连接")
            await screen.wait("添加机器人")
            adopted, = [row for row in api(base, panel_route)["rows"] if row["label"] == new_name]
            assert adopted["key"] not in (prior["key"], latest["key"], legacy["key"])
            assert adopted["status"] == "在线"
            repeat = command("confirm_current", 7, {"connection_ref": legacy["key"]})
            assert repeat["status"] == "failed"
            assert [row["key"] for row in api(base, panel_route)["rows"] if row["label"] == new_name] == [adopted["key"]]
            assert snapshot() == affected and sha(desired) == desired_sha
            assert peer.active is connection and peer.auths == subscriptions + 1
            await screen.select(new_name, key="Tab")
            await screen.select("停止")
            await peer.wait(lambda: peer.active is None, "current pairing stopped")
            screen.keys("Escape")
            await screen.wait("Tab 详情")
            pairing = {"retiredActionsRefused": 4, "missingSelectionRefused": True,
                       "zeroSettingsOrHistoryChangesBeforeCurrentAction": True,
                       "reselectedConnectionStartedAndStopped": True,
                       "oldStyleSameBytesReplacementRetiredReference": True,
                       "runningSocketAndDesiredPreservedBeforeAndAfterConfirmation": True,
                       "additionalConfirmationDidNotRemint": True,
                       "unrelatedCredentialUnchanged": first.read_bytes() == first_bytes}
        if opts.check_unreadable:
            await screen.select("机器人 1", key="Tab")
            await screen.wait("等待首次消息")
            screen.keys("Escape")
            await screen.wait("Tab 详情")
            ledger = first.parent / "events.sqlite"
            # This slot was never started. Inject a fault only into its isolated test directory.
            with ledger.open("xb") as f:
                f.write(b"fixture unreadable history")
            await screen.select("机器人 1", key="Tab")
            detail = await screen.wait("会话列表暂时无法完整读取")
            assert "等待首次消息" not in detail and "已停止" in detail
            assert ledger.read_bytes() == b"fixture unreadable history"
            screen.keys("Escape")
            await screen.wait("Tab 详情")
            status = "已停止" if pairing else "已解绑"
            assert any("项目助手" in row and status in row for row in screen.screen().splitlines())
        if window:
            # Detach only the isolated window observer, never the fixture's runner.
            clients = screen.mux("list-clients","-F","#{client_tty}").splitlines()
            for client in clients:
                screen.mux("detach-client","-t",client)
            native.close(window)
            window = None
        screen.keys("Escape")
        await asyncio.sleep(.3)
        screen.keys("C-q")
        for _ in range(200):
            try: api(base,"/api/health")
            except OSError: break
            await asyncio.sleep(.2)
        else: raise AssertionError("candidate App did not exit after all bots stopped")
        closed = True
        assert model.posts == 0, "read-only management unexpectedly sent a model request"
        return {"hostAppSha256":sha(app), "hostTuiSha256":sha(app.parent/"wecode-tui"),
                "fixturePluginSha256":sha(opts.fixture_bin), "installedSeal":seal, "add":2, "focusKey":"Tab",
                "renamed":"项目助手", "cancelPreservedCredential":True, "confirmedRemovedOnlySelectedCredential":True,
                "dimensions": [[120,36],[44,16]], "screens": states, "nativeWindowsCaptured": bool(opts.native),
                "pairingSelection":pairing,
                "unreadableHistoryNegativeControl":opts.check_unreadable,
                "damagedSlotPreservedHealthyConnectionAndIndependentRestart":opts.check_slot_isolation,
                "theme":opts.theme or "terminal default", "actualWeComAccount":False,"modelCalls":model.posts}
    finally:
        if window:
            native.close(window)
        if screen and not closed:
            try:
                api(base, "/api/tasks", {"instance":"local","task":"cleanup"})
                rows=api(base, f"/api/instances/local/plugin-management/{PKG}")["rows"]
                for i, row in enumerate(rows):
                    for action in row["actions"]:
                        if action["id"] == "stop":
                            api(base,"/api/tasks/local/cleanup/commands",{"id":f"cleanup-{i}",
                                "name":action["name"],"input":action["input"]})
            except (OSError, KeyError):
                pass
        if screen:
            screen.close()
        listener.close()
        await listener.wait_closed()
        model.shutdown()
        model.server_close()

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--launcher", required=True)
    p.add_argument("--fixture-bin", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--check-slot-isolation", action="store_true", help="test damaged slot isolation with an online synthetic sibling")
    p.add_argument("--check-unreadable", action="store_true", help="inject a broken test history after normal operations")
    p.add_argument("--check-pairing-selection", action="store_true", help="ensure only the current synthetic pair accepts management operations")
    p.add_argument("--theme", choices=["dark","light"], help="optional existing user theme override; leave unset for normal startup")
    p.add_argument("--native", type=Path, help="optional WeCode experiments/terminal directory containing capture helpers")
    opts=p.parse_args(); opts.out.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wecode-management-ui-") as scratch:
        data=asyncio.run(asyncio.wait_for(journey(Path(scratch).resolve(),opts),180))
    (opts.out/"journey.json").write_text(json.dumps(data,ensure_ascii=False,indent=2)+"\n")
