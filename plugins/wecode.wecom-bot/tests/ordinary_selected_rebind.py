"""Installed private rebind of one stopped connection, with two real local sockets.

Only fixture-feature binaries and an empty private HOME are used. The documented
ordinary pairing endpoint is emulated on loopback. No real model, QR or account.
"""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading

from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, sha, write
from native_panel import Tui, open_plugins
from ordinary_workspace_default import A_LABEL, B_LABEL, archive_evidence, catalog, close_windows, stop_owner, witness
from owner_workspace_ui import bot_key, choose

NEW = "synthetic-w259-explicitly-replaced"
STALE = "synthetic-w259-second-pending"
ACTION = "replace_credentials"
LABEL = "重新绑定"
INSPECT = f"查询{A_LABEL}可以做哪些本机私密设置"
AI_INPUT = f"请重新绑定{A_LABEL}"
AI_ARGS = {"action": "open_plugin_private_setup", "package": PKG, "connection": A_LABEL, "setup_action": ACTION}
READS = {"Original A", "Original B", "After A"}
CONFIGURE = "wecode_configure"
INSPECT_TOOL = "wecode_inspect"


class FixedModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith("/ai/qc/"):
            self.server.qr_requests += 1
        else:
            self.server.other_gets += 1
        self.send_error(503)

    def do_POST(self):
        status = 200
        try:
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = request["messages"]
            user = next(message["content"] for message in reversed(messages) if message["role"] == "user")
            functions = {tool["function"]["name"] for tool in request.get("tools", [])}
            is_confirm = bool(re.fullmatch(r"确认操作 [0-9a-f-]{36}", user))
            self.server.calls.append(user)
            for fake in (DUMMY, NEW, STALE):
                assert fake not in dumped(request), "fixture credential reached a model request"
            if messages[-1]["role"] != "tool":
                if user in READS:
                    name, arguments = "read", {"path": "rebind-proof.txt"}
                elif user == INSPECT:
                    name, arguments = INSPECT_TOOL, {"topic": "plugin_setup_actions", "package": PKG, "connection": A_LABEL}
                else:
                    assert user == AI_INPUT or is_confirm
                    name, arguments = CONFIGURE, AI_ARGS
                assert name in functions
                message = {"role": "assistant", "tool_calls": [{
                    "id": f"selected-rebind-{len(self.server.calls)}", "type": "function",
                    "function": {"name": name, "arguments": dumped(arguments)},
                }]}
                finish = "tool_calls"
            else:
                raw = messages[-1]["content"]
                value = json.loads(raw)
                view = value.get("value", value)
                if user in READS:
                    assert "W259_ORIGINAL_FILE" in raw
                    response = "Original file read."
                elif user == INSPECT:
                    assert view["connection"] == A_LABEL and view["online"] is False
                    assert [a["id"] for a in view["actions"]] == [ACTION]
                    assert set(view) == {"package", "connection", "status", "online", "actions"}
                    response = "Selected private action read."
                elif not is_confirm:
                    assert view["status"] == "awaiting_local_confirmation" and view["applied"] is False
                    assert view["target"] == A_LABEL and view["actionLabel"] == LABEL
                    self.server.proposal = view["reply"]
                    response = "Selected private proposal ready."
                else:
                    assert view["status"] == "completed" and view["scope"] == "selected_local_setup"
                    response = "Selected private setup completed."
                message, finish = {"role": "assistant", "content": response}, "stop"
            data = dumped({"id": "selected-rebind-fixed", "choices": [
                {"index": 0, "message": message, "finish_reason": finish},
            ]}).encode()
        except BaseException as error:
            self.server.errors.append(type(error).__name__)
            status, data = 400, b'{"error":"fixture refused the request"}'
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


async def exercise(root, opts):
    home = root / "home"
    home.mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if k in {"PATH", "LANG", "TMPDIR", "LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    if opts.entry in ("terminal","terminal-stale","terminal-positive","compat"):
        # It is the same isolated foreground PTY; this only selects its SSH presentation.
        env["SSH_TTY"] = "fixture-foreground-pty"
    kit = json.loads(subprocess.check_output([opts.launcher, "plugin-kit"], env=env))
    launcher = Path(kit["app"]).parent / "wecode"
    model = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FixedModel)
    model.calls, model.errors, model.proposal, model.qr_requests, model.other_gets = [], [], None, 0, 0
    threading.Thread(target=model.serve_forever, daemon=True).start()
    a, b = Synthetic(), Synthetic("second.fixture.bot")
    servers = [await asyncio.start_server(peer.conn, "127.0.0.1", 0) for peer in (a, b)]
    ports = [server.sockets[0].getsockname()[1] for server in servers]
    windows, profile, base, cold = [], None, None, None
    management = f"/api/instances/local/plugin-management/{PKG}"
    try:
        app, profile, work, seal, base = binary_setup(root, opts.fixture_bin, launcher, model, ports[0], env, seed=False)
        (work / "rebind-proof.txt").write_text("W259_ORIGINAL_FILE\n", encoding="utf8")
        tui = Tui(root, launcher, profile, env, cwd=work)
        windows.append(tui)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        state, = list((root / "packages" / ".wecode-managed-v1" / "data-v1").iterdir())
        bslot = state / "bots" / bot_key(b.bot)
        bslot.mkdir(parents=True, mode=0o700)
        bslot.parent.chmod(0o700)
        for peer, endpoint, slot in zip((a, b), ports, (state, bslot)):
            path = slot / "settings.json"
            write(path, dict(version=1, bot_id=peer.bot, private_user=MEMBER, secret=DUMMY,
                             host_port=None, fixture_peer=f"127.0.0.1:{endpoint}",
                             fixture_media_peer=None, fixture_media_ca=None, allowed_group=None,
                             allowed_tools=[], notify_completion=True, media_origins=[]))
            path.chmod(0o600)
        write(bslot / "name.json", B_LABEL)
        (bslot / "name.json").chmod(0o600)
        endpoints = state / "fixture-browser.json"
        write(endpoints, {"qr":f"127.0.0.1:{model.server_port}", "bot":f"127.0.0.1:{ports[0]}"})
        endpoints.chmod(0o600)
        await choose(tui, work, name=A_LABEL)
        await choose(tui, work, name=B_LABEL)

        def view(label):
            panel = api(base, management)
            row, = [row for row in panel["rows"] if row["label"] == label]
            return panel["identity"], row

        async def action(label, verb):
            await tui.select(label, key="Tab")
            await tui.select(verb)
            peer=a if label==A_LABEL else b
            def settled():
                row=view(label)[1]
                return row["online"] is True if verb=="启动" else row["status"]=="已停止"
            await peer.wait(settled,"ordinary selected "+verb+" reached its actual status")
            # Status can refresh the detail before a transient command toast
            # renders. Return only after the authoritative row read-back.
            tui.keys("Escape")

        for peer, label in ((a,A_LABEL),(b,B_LABEL)):
            await action(label, "启动")
            await peer.wait(lambda: view(label)[1]["online"], "host consumed subscription ACK")
            assert not any(x.get("local_setup") for x in view(label)[1]["actions"])
        b_socket=b.active
        assert b_socket is not None
        a_path, b_path=state/"legacy-settings.json", bslot/"settings.json"
        peer_settings=witness(b_path, bslot/"desired.json", bslot/"owner-project.json")
        registry=catalog(root)
        assert len(registry)==2

        if opts.entry == "compat":
            await action(A_LABEL,"停止")
            await a.wait(lambda:not a.clients,"old private action appears after A actually stopped")
            identity,row=view(A_LABEL)
            [selected] = [x for x in row["actions"] if x["id"]==ACTION]
            assert selected["local_setup"] is True and selected.get("terminal_setup") is not True
            frozen=witness(a_path,b_path,bslot/"desired.json",bslot/"owner-project.json")
            await tui.select(A_LABEL,key="Tab")
            await tui.select(LABEL)
            await tui.wait("核对同一机器人")
            tui.keys("Escape")
            await a.wait(lambda: LABEL in (pane := tui.screen()) and "核对同一机器人" not in pane,
                         "normal Escape cancelled that exact private confirmation")
            assert witness(a_path,b_path,bslot/"desired.json",bslot/"owner-project.json")==frozen
            assert view(A_LABEL)[0]==identity and view(A_LABEL)[1]["key"]==row["key"]
            assert a.auths==1 and not a.clients and b.auths==1 and b.active is b_socket
            assert not list((root/"packages").rglob(".setup-*.html"))
            assert not model.calls and not a.notices and not b.notices and not a.error and not b.error
            await close_windows(windows)
            assert await stop_owner(launcher,profile,env,base)
            await b.wait(lambda:not b.clients,"other Bot closes only on explicit ordinary App Stop")
            return dict(entry=opts.entry,appSha256=sha(app),launcherSha256=sha(launcher),
                        authorSha256=sha(opts.fixture_bin),seal=seal,
                        bothInitiallyOnline=True,stillShowsDesktopPrivateAction=True,
                        noTerminalOffer=True,step="normal selected confirmation then cancel before opening",
                        oldCredentialBytesAndScopePreserved=True,otherLiveSocketUnchanged=True,
                        fixedModelRequests=len(model.calls),proactiveFrames=len(a.notices)+len(b.notices))

        async def original(peer, key, message):
            await peer.emit(key, message)
            result=(await peer.result(key))["stream"]
            assert result["finish"] and result["content"]=="Original file read."

        await original(a,"original-a","Original A")
        await original(b,"original-b","Original B")
        a_thread, = [s["context_id"] for s in view(A_LABEL)[1]["sessions"]]
        b_thread, = [s["context_id"] for s in view(B_LABEL)[1]["sessions"]]
        assert a_thread!=b_thread
        tasks=lambda thread: api(base,"/api/tasks/ag-ui-tools/"+thread)
        old_a, old_b=tasks(a_thread),tasks(b_thread)
        a_records, b_records=old_a["records"],old_b["records"]
        assert a_records and b_records and len(model.calls)==4 and not model.errors
        await action(A_LABEL,"停止")
        await a.wait(lambda: not a.clients and any(x.get("local_setup") for x in view(A_LABEL)[1]["actions"]),
                     "A stopped and selected action enabled")
        assert b.active is b_socket
        original_a=a_path.read_bytes()
        original_generation=view(A_LABEL)[1]["key"]
        b_generation=view(B_LABEL)[1]["key"]
        a_owner=witness(state/"owner-project.json")

        def original_books():
            assert tasks(a_thread)==old_a and tasks(b_thread)==old_b

        def only_a(*, current_panel=True):
            if current_panel:
                _, sibling=view(B_LABEL)
                assert sibling["key"]==b_generation and sibling["online"]
            assert b.active is b_socket and b.auths==1
            assert witness(b_path,bslot/"desired.json",bslot/"owner-project.json")==peer_settings
            assert witness(state/"owner-project.json")==a_owner and catalog(root)==registry

        async def close_panel_for_chat():
            for _ in range(5):
                if "Ctrl+J" in tui.screen():
                    return
                tui.keys("Escape")
                await asyncio.sleep(.18)
            await tui.wait("Ctrl+J")

        async def browser(entry, mode, expect_bytes, secret=NEW):
            identity,row=view(A_LABEL)
            start_calls=len(model.calls)
            start_auth=a.auths
            spec=root/"selected-rebind-browser.json"
            write(spec, dict(fixture="ordinary-selected-rebind", root=str(root), base=base,
                             package=PKG,label=A_LABEL,bot=a.bot,sibling=b.bot,secret=secret,
                             seal=seal,revision=identity["revision"],row=row["key"]))
            spec.chmod(0o600)
            a.expected_secret=secret
            if entry=="tui":
                await tui.select(A_LABEL,key="Tab")
                await tui.select(LABEL)
                await tui.wait("核对同一机器人")
                tui.keys("Escape")
                assert a_path.read_bytes()==expect_bytes
                assert not list((root/"packages").rglob(".setup-*.html"))
                await tui.select(LABEL)
                await tui.wait("核对同一机器人")
                tui.keys("Enter")
                await tui.wait("新打开的私密设置页")
            elif entry=="ai":
                await close_panel_for_chat()
                tui.text(INSPECT)
                await tui.wait("Selected private action read.")
                tui.text(AI_INPUT)
                await tui.wait("Selected private proposal ready.")
                assert model.proposal and a_path.read_bytes()==expect_bytes
                assert not list((root/"packages").rglob(".setup-*.html"))
                tui.text(model.proposal)
            proc=await asyncio.create_subprocess_exec(
                "node",str(Path(__file__).with_suffix(".mjs")),str(spec),opts.browser_deps,entry,mode,
                env=env,stdin=asyncio.subprocess.PIPE,stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE)
            progression=[]
            try:
                while True:
                    line=await asyncio.wait_for(proc.stdout.readline(),25)
                    if not line:
                        raise AssertionError((await proc.stderr.read()).decode(errors="replace"))
                    value=json.loads(line)
                    kind=value["kind"]
                    progression.append(kind)
                    if kind=="done":
                        proc.stdin.close()
                        code=await asyncio.wait_for(proc.wait(),15)
                        detail=(await proc.stderr.read()).decode(errors="replace")
                        assert code==0,detail
                        if entry=="ai":
                            await tui.wait("Selected private setup completed.")
                        break
                    if kind=="pair":
                        assert re.fullmatch(r"/pair [a-f0-9]{32}",value["proof"])
                        await a.wait(lambda:a.active is not None,"private temporary subscription")
                        assert a.auths==start_auth+1 and b.active is b_socket
                        await a.emit("pair-proof-"+str(a.auths),value["proof"],
                                     sender="synthetic-other-owner" if mode=="wrong-owner" else MEMBER)
                        await a.wait(lambda:not a.clients,"proof receiver completely closed")
                    elif kind=="challenge":
                        assert a.active is not None and a.auths==start_auth+1
                        assert a_path.read_bytes()==expect_bytes and view(A_LABEL)[1]["key"]==row["key"]
                        only_a()
                    elif kind in ("unchanged","stale"):
                        assert a_path.read_bytes()==expect_bytes and view(A_LABEL)[1]["key"]==row["key"]
                        assert not a.clients
                        only_a()
                        if kind=="stale":
                            # A real, authorized CLI CAS of the same package list,
                            # outside the browser. It must complete while Save is pending.
                            cmd=[app,"plugin-instances","save",root/"selection.db",identity["revision"],
                                 root/"selection.json","--store",root/"packages"]
                            updated=await asyncio.to_thread(subprocess.run,[str(x) for x in cmd],env=env,
                                                           capture_output=True,text=True,timeout=10)
                            assert updated.returncode==0,updated.stderr
                            with sqlite3.connect((root/"selection.db").as_uri()+"?mode=ro",uri=True) as db:
                                new,=db.execute("SELECT revision FROM plugin_requested WHERE instance='local'").fetchone()
                            assert new==identity["revision"]+1
                    else:
                        raise AssertionError("unexpected browser stage")
                    proc.stdin.write(b'{"ok":true}\n')
                    await proc.stdin.drain()
            finally:
                if proc.returncode is None:
                    proc.kill()
                    await proc.wait()
            if mode in ("wrong-bot","ordinary-add"):
                assert a.auths==start_auth and progression==(["done"] if mode=="ordinary-add" else ["unchanged","done"])
            elif mode=="cancel-challenge":
                assert a.auths==start_auth+1 and progression==["challenge","done"]
                await a.wait(lambda:not a.clients,"cancelled challenge socket closed")
            else:
                assert a.auths==start_auth+1 and progression==["pair","stale" if mode=="stale" else "unchanged","done"]
            if entry!="ai":
                assert len(model.calls)==start_calls
            if mode!="save":
                assert a_path.read_bytes()==expect_bytes
                if mode!="stale":
                    assert view(A_LABEL)[1]["key"]==row["key"]
            assert not a.clients and not list((root/"packages").rglob(".setup-*.html"))
            only_a(current_panel=mode!="stale")
            return {"entry":entry,"attempt":mode,"proofCompleted":"pair" in progression,
                    "temporarySubscriptions":a.auths-start_auth,"result":value}

        async def terminal(mode, expect_bytes, secret=NEW):
            identity, row = view(A_LABEL)
            starts, calls, rejected = a.auths, len(model.calls), a.rejected
            explicit_stale_save = False
            assert any(x.get("terminal_setup") and x["id"] == ACTION for x in row["actions"])
            if mode == "negative-no-tty":
                target = dumped({"sha256": identity["sha256"], "target": {"row": row["key"], "action": ACTION}})
                cmd = [launcher,"plugins","setup",PKG + "@" + identity["version"],
                       "--profile",profile,"--expected-revision",identity["revision"],"--selected-setup",target]
                hidden = await asyncio.to_thread(subprocess.run,[str(x) for x in cmd],env=env,
                                                 stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=10)
                assert hidden.returncode != 0 and "交互终端" in hidden.stderr
                assert a_path.read_bytes() == expect_bytes and a.auths == starts
                return {"entry":"terminal","attempt":mode,"refused":True,"temporarySubscriptions":0}
            a.expected_secret = secret
            a.reject_auth = mode == "rejected-secret"
            async def pane_contains(text):
                def visible():
                    pane = tui.screen()
                    assert all(x not in pane for x in (DUMMY,NEW,STALE)), "private terminal input was echoed"
                    return pane if text in pane else None
                await a.wait(lambda:bool(visible()), "synthetic private terminal stage")
                return visible()

            await tui.select(A_LABEL,key="Tab")
            await tui.select(LABEL)
            await tui.wait("核对同一机器人")
            tui.keys("Enter")
            await pane_contains("输入新 Secret")
            stage = None
            if mode == "stale":
                [stage] = list((root/"packages"/".wecode-managed-v1").glob("staging-*/.selected-ready-*"))
            import termios
            pane_tty = tui.mux("display-message","-p","-t","fixture:0.0","#{pane_tty}").strip()
            fd = os.open(pane_tty,os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
            try:
                assert not termios.tcgetattr(fd)[3] & termios.ECHO
            finally:
                os.close(fd)
            assert a_path.read_bytes() == expect_bytes and a.auths == starts
            assert not list((root/"packages").rglob(".setup-*.html"))
            if mode == "cancel-input":
                tui.keys("C-c")
            else:
                tui.text(secret)
                if mode == "rejected-secret":
                    await a.wait(lambda:a.rejected == rejected + 1, "real fixture refused probe login")
                else:
                    pane = await pane_contains("/pair ")
                    [proof] = re.findall(r"/pair [a-f0-9]{32}",pane)
                    assert a.auths == starts + 1
                    assert a_path.read_bytes() == expect_bytes
                    await a.emit("tty-pair-"+str(a.auths),proof,
                                 sender="synthetic-other-owner" if mode == "wrong-owner" else MEMBER)
                    await a.wait(lambda:not a.clients, "terminal proof socket closed before Save")
                    if mode != "wrong-owner":
                        await pane_contains("本人核对通过")
                        assert a_path.read_bytes() == expect_bytes and view(A_LABEL)[1]["key"] == row["key"]
                        only_a()
                        if mode == "stale":
                            cmd=[app,"plugin-instances","save",root/"selection.db",identity["revision"],
                                 root/"selection.json","--store",root/"packages"]
                            changed=await asyncio.to_thread(subprocess.run,[str(v) for v in cmd],env=env,
                                                           capture_output=True,text=True,timeout=10)
                            assert changed.returncode == 0
                            with sqlite3.connect((root/"selection.db").as_uri()+"?mode=ro",uri=True) as db:
                                rev,=db.execute("SELECT revision FROM plugin_requested WHERE instance='local'").fetchone()
                            assert rev == identity["revision"] + 1
                            # Submit only if the verified-old terminal still owns the pane;
                            # its rev may already have been invalidated by the live check.
                            explicit_stale_save = "本人核对通过" in tui.screen()
                            if explicit_stale_save:
                                tui.text("1")
                        elif mode == "save":
                            tui.text("1")
                        else:
                            tui.keys("C-c")
            try:
                if mode == "save":
                    await pane_contains("添加机器人")
                elif mode == "stale":
                    assert stage is not None
                    await a.wait(lambda: not stage.parent.exists(),
                                 "the exact private child's staging was reaped after stale selection")
                    # The regular picker may intentionally hide all old rows after
                    # a new selection revision. Do not require one old label back.
                    assert a_path.read_bytes() == expect_bytes
                    only_a(current_panel=False)
                    pane = tui.screen()
                    assert all(x not in pane for x in (DUMMY,NEW,STALE)), "private terminal input was echoed"
                    flags = {"oldPrompt": "本人核对通过" in pane,
                             "oldAction": LABEL in pane,
                             "addRow": "添加机器人" in pane,
                             "unverifiedState": "暂时无法核对当前状态" in pane,
                             "unknownCompletion": "还不能确认操作结果" in pane}
                    print(dumped({"staleReaped":True,"originalBytesPreserved":True,"paneFlagsAfterReap":flags}),
                          file=sys.stderr,flush=True)
                    await close_panel_for_chat()
                    await open_plugins(tui)
                    await tui.select(A_LABEL,key="Tab")
                    await tui.wait(LABEL)
                    now, nowrow = view(A_LABEL)
                    assert now["revision"] == identity["revision"] + 1 and nowrow["key"] == row["key"]
                    assert a_path.read_bytes() == expect_bytes
                    only_a()
                else:
                    await pane_contains(LABEL)
                    tui.keys("Escape")
                    await pane_contains("添加机器人")
            finally:
                a.reject_auth = False
            assert not a.clients and not list((root/"packages").rglob(".setup-*.html"))
            assert len(model.calls) == calls
            if mode != "save":
                assert a_path.read_bytes() == expect_bytes
                if mode != "stale":
                    assert view(A_LABEL)[1]["key"] == row["key"]
            only_a(current_panel=mode!="stale")
            fact = {"entry":"terminal","attempt":mode,"temporarySubscriptions":a.auths-starts,
                    "refusedSubscriptions":a.rejected-rejected,"ttyEchoChecked":True}
            if mode == "stale":
                fact.update(sentSaveBeforeOldPromptClosed=explicit_stale_save,
                            privateChildStageReaped=True, recoveredByNormalKeys=True,
                            reopenedSelectionRevision=identity["revision"] + 1)
            return fact

        if opts.entry == "terminal-stale":
            attempt = await terminal("stale",original_a,STALE)
            original_books()
            assert a_path.read_bytes() == original_a and len(model.calls) == 4 and not model.errors
            assert not a.notices and not b.notices and not a.error and not b.error
            await close_windows(windows)
            assert await stop_owner(launcher,profile,env,base)
            await b.wait(lambda:not b.clients,"B closes only after explicit App Stop")
            return dict(entry=opts.entry,appSha256=sha(app),launcherSha256=sha(launcher),
                        authorSha256=sha(opts.fixture_bin),seal=seal,attempt=attempt,
                        selectedBytesUnchanged=True,originalBooksUnchanged=True,
                        otherLiveSocketUnchanged=True,fixedModelRequests=len(model.calls),
                        additionalRequestsFromSetup=0,proactiveFrames=len(a.notices)+len(b.notices))

        # The small legitimate mismatch controls use the same normal detail.
        outcomes=[]
        if opts.entry=="web":
            for mode in ("ordinary-add","wrong-bot","wrong-owner","cancel-challenge","cancel"):
                outcomes.append(await browser("web",mode,original_a))
                original_books()
                assert view(A_LABEL)[1]["key"]==original_generation
        if opts.entry == "terminal":
            for mode in ("negative-no-tty","cancel-input","rejected-secret","wrong-owner","cancel-save"):
                outcomes.append(await terminal(mode,original_a))
                original_books()
            outcomes.append(await terminal("save",original_a))
        elif opts.entry == "terminal-positive":
            outcomes.append(await terminal("save",original_a))
        else:
            outcomes.append(await browser(opts.entry,"save",original_a))
        original_books()
        chosen=json.loads(a_path.read_bytes())
        expected=json.loads(original_a)
        assert chosen.pop("secret")==NEW and expected.pop("secret")==DUMMY and chosen==expected
        assert a_path.stat().st_mode&0o777==0o600
        final_generation=view(A_LABEL)[1]["key"]
        assert final_generation!=original_generation
        if opts.entry=="tui":
            # A new pairing generation invalidates the old detail key; the
            # ordinary list must be read again after a confirmed replacement.
            await tui.wait("添加机器人")
        elif opts.entry=="ai":
            await open_plugins(tui)
        await action(A_LABEL,"启动")
        await a.wait(lambda:view(A_LABEL)[1]["online"] and a.active is not None,
                     "rotated credential used by the ordinary runner")
        await original(a,"after-a","After A")
        assert tasks(b_thread)==old_b
        sessions=view(A_LABEL)[1]["sessions"]
        assert {s["context_id"] for s in sessions}=={a_thread}
        a_after=tasks(a_thread)
        assert len(a_after["records"])>len(a_records)
        assert a_after["records"][:len(a_records)]==a_records
        await action(A_LABEL,"停止")
        await a.wait(lambda:not a.clients and any(x.get("local_setup") for x in view(A_LABEL)[1]["actions"]),
                     "A stopped for the stale confirmation control")
        after_bytes=a_path.read_bytes()
        new_revision=view(A_LABEL)[0]["revision"]
        if opts.entry=="web":
            new_revision+=1
            outcomes.append(await browser("web","stale",after_bytes,STALE))
        elif opts.entry=="terminal":
            new_revision+=1
            outcomes.append(await terminal("stale",after_bytes,STALE))
        assert tasks(a_thread)==a_after and tasks(b_thread)==old_b
        only_a(current_panel=opts.entry not in ("web","terminal"))
        calls=len(model.calls)
        assert calls==(12 if opts.entry=="ai" else 6) and not model.errors and not a.error and not b.error
        assert not a.notices and not b.notices and model.qr_requests==0

        # Pending UI/host closure did not persist a synthetic password marker
        # anywhere outside its generated private settings and ephemeral browser state.
        checked=0
        for path in root.rglob("*"):
            if not path.is_file() or not any(x in path.name for x in (".sqlite",".db",".log")):
                continue
            data=path.read_bytes()
            assert not any(s.encode() in data for s in (DUMMY,NEW,STALE))
            checked+=1
        assert checked>0
        archive_evidence(root, opts.evidence, dict(
            aThread=a_thread,bThread=b_thread,originalA=old_a,originalB=old_b,continuedA=a_after))
        def logical(records):
            encoded=json.dumps(records,sort_keys=True,ensure_ascii=False,separators=(",",":")).encode()
            return {"count":len(records),"canonicalSHA256":hashlib.sha256(encoded).hexdigest()}
        await close_windows(windows)
        assert await stop_owner(launcher,profile,env,base)
        await b.wait(lambda:not b.clients,"B closes only on explicit App Stop")
        cold=subprocess.Popen([str(launcher),"serve","--profile",str(profile)],env=env,
                              stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        for _ in range(180):
            assert cold.poll() is None
            try:
                api(base,"/api/health")
                break
            except OSError:
                await asyncio.sleep(.06)
        else:
            raise AssertionError("cold ordinary App never started")
        # Author history is tied to the selected original Bot/owner, not to a
        # deleted and recreated slot. Validate actual original saved results.
        assert tasks(a_thread)==a_after and tasks(b_thread)==old_b and len(model.calls)==calls
        assert view(A_LABEL)[1]["key"]==final_generation and view(B_LABEL)[1]["key"]==b_generation
        assert view(A_LABEL)[0]["revision"]==new_revision
        assert a_path.read_bytes()==after_bytes and catalog(root)==registry
        assert await stop_owner(launcher,profile,env,base)
        assert await asyncio.to_thread(cold.wait,timeout=15)==0
        cold=None
        return dict(entry=opts.entry,appSha256=sha(app),launcherSha256=sha(launcher),authorSha256=sha(opts.fixture_bin),
                    seal=seal,attempts=outcomes,oneReplacement=True,ownerAndWorkspaceUnchanged=True,
                    keptOriginalThreadsAndReceipts=True,siblingOriginalSocketAndCredentialKept=True,
                    existingA=logical(a_records),continuedA=logical(a_after["records"]),existingB=logical(b_records),
                    explicitStopThenColdRead=True,clearModelInputsOrReceiptsContainingCredential=0,
                    syntheticFixtureLedgerFilesChecked=checked,fixedModelRequests=calls,realModelRequests=0,
                    externalChannelCalls=0,privateQrsRequested=model.qr_requests,
                    otherFixedPeerGets=model.other_gets)
    finally:
        await close_windows(windows)
        if profile is not None and base is not None:
            await stop_owner(launcher,profile,env,base)
        if cold is not None:
            await asyncio.to_thread(cold.wait,timeout=15)
        for server in servers:
            server.close()
            await server.wait_closed()
        model.shutdown()
        model.server_close()


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher",type=Path,required=True)
    parser.add_argument("--fixture-bin",type=Path,required=True)
    parser.add_argument("--browser-deps")
    parser.add_argument("--evidence",type=Path,help="new private directory for copied synthetic task/catalogue books")
    parser.add_argument("--entry",choices=("tui","web","ai","terminal","terminal-stale","terminal-positive","compat"),default="web")
    args=parser.parse_args()
    if args.entry in ("tui","web","ai") and args.browser_deps is None:
        parser.error("--browser-deps is required for desktop arms")
    args.launcher=args.launcher.resolve(strict=True)
    args.fixture_bin=args.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-w259-rebind-") as folder:
        result=asyncio.run(asyncio.wait_for(exercise(Path(folder).resolve(),args),240))
    print(dumped(result))
