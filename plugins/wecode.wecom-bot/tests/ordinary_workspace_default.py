"""Change one paired Bot's future workspace through an installed WeCode TUI.

Uses the existing isolated loopback WebSocket author fixture and a fixed HTTP
model. No credentials, commercial service, model quality claim, or file probe
outside the three directories this script creates.
"""
import argparse
import asyncio
from contextlib import closing
import http.server
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import threading
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, port, sha, write
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import bot_key, choose

A_LABEL = label(BOT, legacy=True)
B_LABEL = "Fixture workspace B"
CHANGE = "更换新会话工作区"
AI_INPUT = f"将{A_LABEL}的新会话工作区改为当前项目"
AI_ARGS = {"action": "change_channel_workspace", "package": PKG, "connection": A_LABEL}
READS = {"Read the marker for " + part for part in ("held A", "old A", "new A", "unchanged B")}
OLD = "WORKSPACE_PROBE_OLD"
NEW = "WORKSPACE_PROBE_NEW"


class FixedModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        status = 200
        try:
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = request["messages"]
            user = next(m["content"] for m in reversed(messages) if m["role"] == "user")
            tools = {t["function"]["name"] for t in request.get("tools", [])}
            self.server.requests.append(user)
            is_ai = user == AI_INPUT or bool(re.fullmatch(r"确认操作 [0-9a-f-]{36}", user))
            if messages[-1]["role"] != "tool":
                if is_ai:
                    assert "wecode_configure" in tools
                    name, parameters = "wecode_configure", AI_ARGS
                else:
                    assert user in READS and "read" in tools and "inventory_count" not in tools
                    if user.endswith("held A"):
                        self.server.entered.set()
                        assert self.server.release.wait(60)
                    name, parameters = "read", {"path": "workspace-probe.txt"}
                message = {"role": "assistant", "tool_calls": [{
                    "id": f"workspace-{len(self.server.requests)}", "type": "function",
                    "function": {"name": name, "arguments": dumped(parameters)},
                }]}
                finish = "tool_calls"
            else:
                raw = dumped(messages[-1]["content"])
                if is_ai and user == AI_INPUT:
                    receipt = json.loads(messages[-1]["content"])
                    view = receipt.get("value", receipt)
                    assert view["status"] == "awaiting_local_confirmation" and view["applied"] is False
                    self.server.confirmation = view["reply"]
                    assert str(self.server.scratch) not in raw and DUMMY not in raw
                    result = "Workspace proposal ready."
                elif is_ai:
                    receipt = json.loads(messages[-1]["content"])
                    view = receipt.get("value", receipt)
                    assert view["status"] == "applied" and view["workspaceRevision"] == 1
                    result = "Workspace change confirmed."
                else:
                    markers = re.findall(r"WORKSPACE_PROBE_(?:OLD|NEW)", raw)
                    assert len(set(markers)) == 1, "exact native read result missing"
                    result = "Verified " + markers[0]
                message, finish = {"role": "assistant", "content": result}, "stop"
            data = dumped({"id": "workspace-fixed", "choices": [
                {"index": 0, "message": message, "finish_reason": finish}
            ]}).encode()
        except BaseException as error:
            self.server.errors.append(repr(error))
            status, data = 400, b'{"error":"fixed workspace fixture refused the request"}'
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def catalog(root):
    path = root / "packages" / ".wecode-managed-v1" / "catalog.sqlite"
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        columns = {row[1] for row in db.execute("PRAGMA table_info(channel_workspaces_v1)")}
        defaults = ("default_directory, default_revision" if "default_revision" in columns else "NULL, 0")
        return {row[2]: row[:2] + row[3:] for row in db.execute(
            "SELECT owner, package, source, binding, directory, " + defaults +
            " FROM channel_workspaces_v1 ORDER BY source"
        )}


def archive_evidence(root, directory, records):
    if directory is None:
        return
    directory.mkdir(mode=0o700)
    # Only these two stores from this new synthetic run. Never export a profile,
    # ready token, private settings, or any author-side connection file.
    task, = [db for db in root.rglob("tasks.sqlite") if db.is_file()]
    packages = root / "packages" / ".wecode-managed-v1" / "catalog.sqlite"
    expectations = {"tasks": task, "catalog": packages}
    for name, source in expectations.items():
        with closing(sqlite3.connect(source.as_uri() + "?mode=ro", uri=True)) as before:
            with closing(sqlite3.connect(directory / (name + ".sqlite"))) as after:
                before.backup(after)
    write(directory / "book.json", records)


def witness(*paths):
    return [(p.stat().st_ino, sha(p)) for p in paths]


async def close_windows(windows):
    for window in reversed(windows):
        try:
            window.keys("C-q")
        except subprocess.CalledProcessError:
            pass
    if windows:
        await asyncio.sleep(.4)
    for window in reversed(windows):
        window.close()
    windows.clear()


async def stop_owner(launcher, profile, env, base):
    try:
        api(base, "/api/health")
    except OSError:
        return False
    stopped = await asyncio.to_thread(
        subprocess.run, [str(launcher), "stop", "--profile", str(profile)],
        env=env, capture_output=True, text=True, timeout=20,
    )
    assert stopped.returncode == 0, stopped.stdout + stopped.stderr
    for _ in range(100):
        try:
            api(base, "/api/health")
        except OSError:
            return True
        await asyncio.sleep(.08)
    raise AssertionError("ordinary Stop did not release the isolated owner")


async def exercise(root, options):
    home, old = root / "home", root / "old"
    home.mkdir(mode=0o700)
    old.mkdir(mode=0o700)
    (old / "workspace-probe.txt").write_text(OLD)
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "LANG", "TMPDIR", "LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    kit = json.loads(subprocess.check_output([options.launcher, "plugin-kit"], env=env))
    launcher = Path(kit["app"]).parent / "wecode"
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FixedModel)
    model.requests, model.errors, model.confirmation = [], [], None
    model.scratch = root
    model.entered, model.release = threading.Event(), threading.Event()
    threading.Thread(target=model.serve_forever, daemon=True).start()
    a, b = Synthetic(), Synthetic("second.fixture.bot")
    peers = [await asyncio.start_server(peer.conn, "127.0.0.1", 0) for peer in (a, b)]
    ports = [server.sockets[0].getsockname()[1] for server in peers]
    windows, cold = [], None
    profile, base = None, None
    management = f"/api/instances/local/plugin-management/{PKG}"
    try:
        app, profile, current, seal, base = binary_setup(
            root, options.fixture_bin, launcher, model, ports[0], env, seed=False,
        )
        (current / "workspace-probe.txt").write_text(NEW)
        tui = Tui(root, launcher, profile, env, cwd=old)
        windows.append(tui)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        private_root = root / "packages" / ".wecode-managed-v1" / "data-v1"
        state, = [leaf for leaf in private_root.iterdir() if leaf.is_dir()]
        bslot = state / "bots" / bot_key(b.bot)
        bslot.mkdir(parents=True, mode=0o700)
        bslot.parent.chmod(0o700)
        for peer, endpoint, slot in zip((a, b), ports, (state, bslot)):
            settings = slot / "settings.json"
            write(settings, dict(version=1, bot_id=peer.bot, private_user=MEMBER, secret=DUMMY,
                                 notify_completion=True, fixture_peer=f"127.0.0.1:{endpoint}"))
            settings.chmod(0o600)
        write(bslot / "name.json", B_LABEL)
        (bslot / "name.json").chmod(0o600)
        await choose(tui, old, name=A_LABEL)
        await choose(tui, old, name=B_LABEL)
        before = catalog(root)
        assert len(before) == 2 and all(row[3:] == (str(old), None, 0) for row in before.values())
        owners = (state / "owner-project.json", bslot / "owner-project.json")
        a_source, b_source = (json.loads(path.read_bytes())["source"] for path in owners)
        for peer, name in ((a, A_LABEL), (b, B_LABEL)):
            await tui.select(name, key="Tab")
            await tui.select("启动")
            await peer.wait(lambda: peer.active is not None, f"{name} connected")
            tui.keys("Escape")
        sockets = [a.active, b.active]
        # First normal Start migrates the intentionally seeded legacy settings.
        # Check the actual post-Start credential and desired records unchanged.
        a_settings = state / "legacy-settings.json"
        identities = (*owners, a_settings, bslot / "settings.json",
                      state / "desired.json", bslot / "desired.json")
        originals = witness(*identities)
        panel_before = api(base, management)
        old_row, = [row for row in panel_before["rows"] if row["label"] == A_LABEL]
        old_choice = old_row["workspace"]["choice"]
        assert old_row["workspace"]["current"] == str(old) and old_choice["destination"] == str(current)
        stale = {k: panel_before["identity"][k] for k in ("sha256", "revision")}
        stale["workspace"] = old_choice["selection"]
        ready = root / "launch-runtime" / "ready.json"
        generation = json.loads(ready.read_bytes())["generation"]

        async def outcome(peer, event, text, expected):
            await peer.emit(event, text)
            sent = (await peer.result(event))["stream"]
            assert sent["content"] == expected, (event, sent, model.errors)

        async def editing():
            await tui.select(A_LABEL, key="Tab")
            await tui.select(CHANGE)
            await tui.wait(str(current))

        await a.emit("held-a", "Read the marker for held A")
        await a.wait(model.entered.is_set, "old A admitted before change")
        await editing()
        tui.keys("Escape")
        assert catalog(root) == before and len(model.requests) == 1
        if options.entry == "tui":
            await tui.select(CHANGE)
            await tui.wait(str(current))
            tui.keys("Enter")
            await tui.wait("操作已完成。")
        elif options.entry == "web":
            spec = root / "workspace-browser.json"
            write(spec, dict(fixture="w259-selected-workspace", base=base, package=PKG,
                             label=A_LABEL, destination=str(current)))
            browser = await asyncio.create_subprocess_exec(
                "node", str(Path(__file__).with_suffix(".mjs")), str(spec), options.browser_deps,
                env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
            )
            output, error = await browser.communicate()
            assert browser.returncode == 0, error.decode(errors="replace")
            assert json.loads(output)["confirmedWrites"] == 1
        else:
            for _ in range(4):
                if "Ctrl+J" in tui.screen():
                    break
                tui.keys("Escape")
                await asyncio.sleep(.25)
            await tui.wait("Ctrl+J")
            tui.text(AI_INPUT)
            await tui.wait("Workspace proposal ready.")
            assert catalog(root) == before and model.confirmation is not None
            tui.text(model.confirmation)
            await tui.wait("Workspace change confirmed.")
        committed = catalog(root)
        assert committed == {**before, a_source: before[a_source][:-2] + (str(current), 1)}
        assert [a.active, b.active] == sockets and [a.auths, b.auths] == [1, 1]
        assert json.loads(ready.read_bytes())["generation"] == generation and not model.release.is_set()

        for use_header, expected in ((False, 403), (True, 409)):
            headers = {"Content-Type": "application/json"}
            if use_header:
                headers["x-wecode-local-request"] = "1"
            request = Request(base + management + "/local-setup", dumped(stale).encode(), headers=headers)
            try:
                with build_opener(ProxyHandler({})).open(request, timeout=5):
                    raise AssertionError("a stale or unauthorized change was accepted")
            except HTTPError as error:
                assert error.code == expected
            assert catalog(root) == committed

        model.release.set()
        assert (await a.result("held-a"))["stream"]["content"] == "Verified " + OLD
        await outcome(a, "old-a", "Read the marker for old A", "Verified " + OLD)
        await outcome(b, "own-b", "Read the marker for unchanged B", "Verified " + OLD)
        prior = api(base, management)
        a_row, = [row for row in prior["rows"] if row["label"] == A_LABEL]
        b_row, = [row for row in prior["rows"] if row["label"] == B_LABEL]
        assert a_row["workspace"]["current"] == str(current) and a_row["workspace"]["choice"] is None
        assert b_row["workspace"]["current"] == str(old) and committed[b_source] == before[b_source]
        old_session, = a_row["sessions"]
        sibling_session, = b_row["sessions"]
        old_thread = old_session["context_id"]
        sibling_thread = sibling_session["context_id"]
        assert old_thread != sibling_thread
        key = lambda thread: "/api/tasks/ag-ui-tools/" + thread
        old_book, sibling_book = api(base, key(old_thread)), api(base, key(sibling_thread))
        before_new = len(model.requests)
        await outcome(a, "new-a", "/new", "已开始新会话。")
        assert len(model.requests) == before_new and api(base, key(old_thread)) == old_book
        await outcome(a, "first-new", "Read the marker for new A", "Verified " + NEW)
        after = api(base, management)
        a_next, = [row for row in after["rows"] if row["label"] == A_LABEL]
        new_thread = next(entry["context_id"] for entry in a_next["sessions"] if entry["context_id"] != old_thread)
        assert new_thread not in (old_thread, sibling_thread)
        assert api(base, key(old_thread)) == old_book and api(base, key(sibling_thread)) == sibling_book
        assert witness(*identities) == originals
        assert [a.active, b.active] == sockets and [a.auths, b.auths] == [1, 1]
        new_book = api(base, key(new_thread))
        final_calls = len(model.requests)
        assert final_calls == (8 if options.entry != "ai" else 12) and not model.errors
        archive_evidence(root, options.evidence, dict(
            oldThread=old_thread, newThread=new_thread, siblingThread=sibling_thread,
            old=old_book, new=new_book, sibling=sibling_book, requests=model.requests,
            registered={scope: list(row) for scope, row in before.items()},
            selected={scope: list(row) for scope, row in committed.items()},
        ))
        # The ordinary owner must stay up with both background connections
        # after the last TUI closes. Stop it explicitly before the cold read.
        await close_windows(windows)
        assert api(base, "/api/health") and [a.active, b.active] == sockets
        assert await stop_owner(launcher, profile, env, base)
        await a.wait(lambda: a.active is None, "old A socket closed after explicit Stop")
        await b.wait(lambda: b.active is None, "old B socket closed after explicit Stop")
        cold = subprocess.Popen([str(launcher), "serve", "--profile", str(profile)], env=env,
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(180):
            assert cold.poll() is None
            try:
                api(base, "/api/health")
                break
            except OSError:
                await asyncio.sleep(.05)
        else:
            raise AssertionError("reopened App unavailable")
        assert api(base, key(old_thread)) == old_book and api(base, key(sibling_thread)) == sibling_book
        assert catalog(root) == committed and len(model.requests) == final_calls
        assert await stop_owner(launcher, profile, env, base)
        assert await asyncio.to_thread(cold.wait, timeout=15) == 0
        cold = None
        return dict(entry=options.entry, appSha256=sha(app), fixtureAuthorSha256=sha(options.fixture_bin),
                    seal=seal, defaultChanges=1, unchangedSibling=True, liveConnectionGenerations=2,
                    unconfirmedAndCancelledUnchanged=True, staleAndMissingLocalHeaderStatuses=[409,403],
                    backgroundKeptRunningAfterTuiClosed=True, explicitOwnerStopAndColdStart=True,
                    approvedDestinationUsedByNewInput=True, activeAndOldContinuationUseOriginal=True,
                    newCommandModelRequests=0, coldReadRequestsToModel=0, loopbackModelRequests=final_calls,
                    realWeCom=False, autonomousModelQuality=False)
    finally:
        model.release.set()
        await close_windows(windows)
        if profile is not None and base is not None:
            await stop_owner(launcher, profile, env, base)
        if cold is not None:
            await asyncio.to_thread(cold.wait, timeout=15)
        for server in peers:
            server.close()
            await server.wait_closed()
        model.shutdown()
        model.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", required=True)
    parser.add_argument("--fixture-bin", required=True, type=Path)
    parser.add_argument("--entry", choices=("tui", "web", "ai"), default="tui")
    parser.add_argument("--browser-deps")
    parser.add_argument("--evidence", type=Path, help="new private directory for the two synthetic ledger snapshots")
    options = parser.parse_args()
    if options.entry == "web" and not options.browser_deps:
        parser.error("--entry web requires the installed Playwright module directory")
    options.fixture_bin = options.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-workspace-change-") as folder:
        result = asyncio.run(asyncio.wait_for(exercise(Path(folder).resolve(), options), 160))
    print(dumped(result))
