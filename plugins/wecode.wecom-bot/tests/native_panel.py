"""Native wecode /plugins acceptance using real keyboard actions via a private tmux PTY.

The installed host and candidate author run normally. Fixture Bot identities,
WebSockets and the model are local; no genuine credentials are entered. This
script never starts a persistent host separately from the normal TUI launcher.
"""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import threading

from installed import (
    BOT, CALC, DUMMY, FOLLOW, GROUP, MEMBER, ROOM, WAIT, Model, Synthetic, api,
    binary_setup, sha, write,
)


class Tui:
    def __init__(self, root, launcher, profile, env):
        self.args = ["tmux", "-S", str(root / "tty.sock"), "-f", "/dev/null"]
        line = shlex.join(["env", "-i", *(f"{k}={v}" for k, v in env.items()),
                           str(launcher), "--profile", str(profile)])
        self.mux("new-session", "-d", "-x", "120", "-y", "36", "-s", "fixture",
                 "-c", str(root / "work"), line)

    def mux(self, *arguments):
        return subprocess.run([*self.args, *arguments], text=True, capture_output=True,
                              check=True, timeout=6).stdout

    def screen(self):
        return self.mux("capture-pane", "-p", "-t", "fixture:0.0")

    def keys(self, *keys):
        self.mux("send-keys", "-t", "fixture:0.0", *keys)

    def text(self, value):
        if value:
            self.keys("-l", value)
        self.keys("Enter")

    async def wait(self, value, limit=10):
        end = asyncio.get_running_loop().time() + limit
        while asyncio.get_running_loop().time() < end:
            visible = self.screen()
            if (any(v in visible for v in value) if isinstance(value, tuple) else value in visible):
                return visible
            await asyncio.sleep(.06)
        # Only synthetic names appear in this isolated profile. Omit any secret.
        raise AssertionError(f"missing {value!r}: {self.screen().replace(DUMMY, '[fixture]')}")

    async def select(self, label):
        await self.wait(label)
        for _ in range(8):
            self.keys("Up")
            await asyncio.sleep(.07)
        for _ in range(12):
            lines = self.screen().splitlines()
            if any(line.lstrip().startswith("›") and label in line for line in lines):
                self.keys("Enter")
                return
            self.keys("Down")
            await asyncio.sleep(.08)
        raise AssertionError(f"visible target could not be focused: {label}")

    def close(self):
        try:
            self.mux("kill-server")
        except subprocess.CalledProcessError:
            pass


def label(bot):
    h = hashlib.sha256()
    for item in ("bot", bot):
        data = item.encode()
        h.update(len(data).to_bytes(8, "big"))
        h.update(data)
    return "机器人 " + h.hexdigest()[-8:]


async def config(tui, root, bot, peer):
    await tui.select("添加机器人")
    await tui.wait("输入一个数字后按 Enter")
    tui.text("3")
    for question, answer in [("Bot ID",bot), ("Bot Secret",DUMMY), ("userid",MEMBER),
                             ("chatid",ROOM), ("工具名","inventory_count"), ("HTTPS",""),
                             ("notify",""), ("approve","approve")]:
        await tui.wait(question)
        # Only submit once the no-echo author prompt is attached to the PTY.
        await asyncio.sleep(.08)
        tui.text(answer)
    await tui.wait(label(bot))
    item = next(path for path in root.rglob("settings.json")
                if json.loads(path.read_bytes()).get("bot_id") == bot)
    state = json.loads(item.read_bytes())
    state["fixture_peer"] = f"127.0.0.1:{peer}"
    write(item, state)


async def exercise(root, opts):
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
    model.requests = []
    model.images = []
    model.entered = threading.Event()
    model.release = threading.Event()
    threading.Thread(target=model.serve_forever, daemon=True).start()
    bots = [Synthetic(), Synthetic("second.fixture.bot")]
    peers = [await asyncio.start_server(bot.conn, "127.0.0.1", 0) for bot in bots]
    env = {key: value for key, value in os.environ.items() if key in {"PATH", "LANG", "TMPDIR"}}
    home = root / "home"
    home.mkdir()
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    launcher = Path(json.loads(subprocess.check_output([opts.launcher,"plugin-kit"]))["app"]).parent / "wecode"
    screen = None
    finished = False
    try:
        app, profile, work, seal, base = binary_setup(
            root, opts.fixture_bin, launcher, model, 0, env, seed=False
        )
        screen = Tui(root, launcher, profile, env)
        await screen.wait("Ctrl+J")
        screen.text("/plugins")
        await screen.select("wecode.wecom-bot")
        candidate = await screen.wait(("添加机器人", "管理连接"))
        if "添加机器人" not in candidate:
            await screen.select("管理连接")
        for bot, listener in zip(bots, peers):
            await config(screen, root, bot.bot, listener.sockets[0].getsockname()[1])
        if opts.qr_smoke:
            await screen.select("添加机器人")
            await screen.wait("输入一个数字后按 Enter")
            screen.keys("Enter")
            await screen.wait("扫一扫")
            screen.keys("C-c")
            await screen.wait("添加机器人")
        for bot in bots:
            await screen.select(label(bot.bot))
            await screen.select("启动")
            await bot.wait(lambda: bot.active is not None, f"{bot.bot} subscribed")
            screen.keys("Escape")
        end = asyncio.get_running_loop().time() + 12
        while True:
            visible = screen.screen()
            if all(any(label(bot.bot) in line and "在线" in line
                       for line in visible.splitlines()) for bot in bots):
                break
            assert asyncio.get_running_loop().time() < end, visible
            await asyncio.sleep(.06)
        await asyncio.gather(bots[0].emit("identical", CALC), bots[1].emit("identical", GROUP))
        await asyncio.gather(*(bot.result("identical") for bot in bots))
        await screen.select(label(bots[1].bot))
        await screen.select("私聊")
        await screen.wait("Room task complete.")
        assert len(model.requests) == 3, model.requests
        assert "Stock: 13/3" not in screen.screen()
        assert json.loads((work/"inventory-result.json").read_text()) == {"stock":13,"records":3}
        async def plugins():
            screen.text("/plugins")
            await screen.select("wecode.wecom-bot")
            candidate = await screen.wait(("添加机器人", "管理连接"))
            if "添加机器人" not in candidate:
                await screen.select("管理连接")
        await plugins()
        if opts.native_continuation:
            await screen.select(label(bots[0].bot))
            await screen.select("私聊")
            await screen.wait("Stock: 13/3")
            def wire_count():
                return [sum(len(frames) for frames in bot.posts.values()) + len(bot.notices)
                        for bot in bots]
            sent_count=wire_count()
            screen.text(FOLLOW)
            await screen.wait("Corrected heading; earlier reconciliation retained.")
            assert len(model.requests)==4
            assert wire_count()==sent_count
            await bots[0].emit("waiting", WAIT)
            await bots[0].wait(model.entered.is_set, "A model is in flight")
            await screen.wait(WAIT)
            screen.keys("C-s")
            await bots[0].wait(lambda:"req-waiting" in bots[0].posts,"native Stop settled A")
            model.release.set()
            assert all(item.get("stream",{}).get("content")!="late result" for item in bots[0].posts["req-waiting"])
            await bots[1].emit("unaffected","/status")
            assert "Room task complete." in (await bots[1].result("unaffected"))["stream"]["content"]
            await plugins()
        for bot in bots:
            await screen.select(label(bot.bot))
            await screen.select("停止")
            await bot.wait(lambda: bot.active is None, f"{bot.bot} independently stopped")
            screen.keys("Escape")
        # Let the standalone Escape from the last detail arrive first; otherwise
        # the terminal can decode Esc + Ctrl+Q as one Alt-modified key.
        await asyncio.sleep(.3)
        screen.keys("C-q")
        deadline=asyncio.get_running_loop().time()+8
        while True:
            try:
                screen.mux("has-session", "-t", "fixture")
            except subprocess.CalledProcessError:
                break
            assert asyncio.get_running_loop().time()<deadline, "native TUI did not close on Ctrl+Q"
            await asyncio.sleep(.1)
        # Keep the temporary profile/store intact until its automatically started
        # App exits. Deleting the fixture while it still owns the profile is not
        # a normal lifecycle and can strand the test process.
        deadline=asyncio.get_running_loop().time()+45
        while True:
            try:
                api(base, "/api/health")
            except OSError:
                break
            assert asyncio.get_running_loop().time()<deadline, "automatic App did not release the fixture"
            await asyncio.sleep(.2)
        finished=True
        return {"automatic_app_ended_after_last_stop": True,"host_app_sha256":sha(app),"fixture_author_sha256":sha(opts.fixture_bin),
                "both_added_in_plugins": True, "both_online":True,
                "selected_original_native_history":True,"other_bot_history_absent":True,
                "model_requests":len(model.requests),"real_wecom":False,
                "native_local_continuation_and_precise_stop":opts.native_continuation}
    finally:
        if screen and not finished:
            # Release fixture keepalive if an assertion interrupts the UI.
            try:
                from installed import PKG
                api(base, "/api/tasks", {"instance":"local","task":"cleanup"})
                rows = api(base, f"/api/instances/local/plugin-management/{PKG}")["rows"]
                for i,row in enumerate(rows):
                    if any(a["id"]=="stop" for a in row["actions"]):
                        api(base,"/api/tasks/local/cleanup/commands",{"id":f"cleanup-{i}",
                            "name":f"{PKG}::wecom-bot.manage","input":{"operation":"stop","bot_key":row["key"]}})
            except (OSError, KeyError):
                pass
        if screen:
            screen.close()
        for bot, peer in zip(bots, peers):
            peer.close()
            for writer in tuple(bot.clients):
                writer.close()
        model.release.set()
        model.shutdown()
        model.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-bin", type=Path, required=True)
    parser.add_argument("--launcher", default="wecode")
    parser.add_argument("--native-continuation", action="store_true")
    parser.add_argument("--qr-smoke", action="store_true", help="render official QR without scanning or binding")
    opts = parser.parse_args()
    opts.fixture_bin = opts.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-bot-native-") as scratch:
        evidence = asyncio.run(asyncio.wait_for(exercise(Path(scratch).resolve(), opts), 120))
    print(json.dumps(evidence, ensure_ascii=False))
