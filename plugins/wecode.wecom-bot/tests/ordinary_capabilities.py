"""Installed, owner-bound WeCom UI on loopback: native Skill use and original-task questions.

Run with an isolated cargo dev-install launcher and the fixture-feature plugin.
Only synthetic traffic and disposable workspaces; this does not score a real model.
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
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

from installed import confirm_seeded_connections, management_input
from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, dumped, sha, write
from native_panel import Tui, label, open_plugins
import ordinary_memory as memory
import ordinary_controls as controls
import ordinary_resume as recovery
from owner_workspace_ui import accepted, choose, close_private_windows


SKILL_QUERY = "Use the stock intake Skill to make a checked inventory report."
ASK_QUERY = "Stop and ask me which warehouse I want before issuing the inventory report."
STOP_QUERY = "Now ask which warehouse to use on the next shift."
LOCAL_ONLY = "OWNER-QUESTION-DETAIL"
ACK = "Warehouse East selected."
QUESTION = {"questions":[{"question":f"Which warehouse ({LOCAL_ONLY})?", "header":"Warehouse",
    "multiSelect":False, "options":[{"label":"East","description":"Eastern site"},
                                  {"label":"West","description":"Western site"}]}]}


def local_question(base, path, project, data=None):
    request = Request(base+path, None if data is None else dumped(data).encode(), headers={
        "Content-Type":"application/json", "x-wecode-local-request":"1",
        "x-wecode-native-question-project":project})
    try:
        with build_opener(ProxyHandler({})).open(request,timeout=5) as response:
            return response.status,json.load(response)
    except HTTPError as error:
        with error:
            return error.code,None


async def check_question(peer, tui, model, base, project, manage, web_probe=None):
    """Positive via the actual TUI; HTTP negative controls cannot answer for another question."""
    digest = hashlib.sha256(str(project.resolve()).encode()).hexdigest()
    def notice(event):
        return any("本机" in x.get("stream",{}).get("content","")
                   and not x["stream"]["finish"] for x in peer.posts.get("req-"+event,[]))
    async def pending(event):
        try:
            await peer.wait(lambda: notice(event) or model.errors, "local-only question notice for "+event)
            assert not model.errors,model.errors
        except AssertionError as error:
            # This fixture owns both loopback peers: preserve which boundary failed,
            # without writing a profile, credentials, workspace or actual user data.
            status=manage("status")
            facts={"model":model.observed,"model_errors":model.errors,
                   "callbacks":[x.get("stream",{}).get("content") for x in peer.posts.get("req-"+event,[])],
                   "host_record_kinds":[]}
            if status.get("sessions"):
                thread=status["sessions"][0]["threadId"]
                records=api(base,"/api/tasks/ag-ui-tools/"+thread)["records"]
                facts["host_record_kinds"]=[next(iter(r)) for r in records]
            raise AssertionError(f"pending question: {facts}") from error
        session,=manage("status")["sessions"]
        path = f"/api/ag-ui/tools/threads/{session['threadId']}/runs/{session['runId']}/native-question-v1"
        status,read = local_question(base,path,digest)
        assert status==200 and read["pending"]["channelReply"] is True,(status,read)
        offer=read["pending"]
        assert LOCAL_ONLY in offer["question"] and offer["questions"][0]["options"][0]["label"]=="East"
        body={"id":offer["id"],"epoch":offer["epoch"],"answer":{"kind":"choices","replies":[{"selected":[0]}]}}
        return path,body
    path,body=await pending("intake")
    assert local_question(base,path,digest,body)[0]==403 # old client: no audience declaration
    body["channelReply"]=True
    assert local_question(base,path,"0"*64,body)[0]==403
    assert local_question(base,path,digest,dict(body,epoch=body["epoch"]+1))[0]==409
    assert local_question(base,path,digest,dict(body,id=body["id"]+"-retired"))[0]==409
    assert len(model.observed)==1 and not model.errors,model.errors
    await tui.select(label(BOT,legacy=True),key="Tab"); await tui.select("私聊")
    await tui.wait("答复用于原渠道")
    assert LOCAL_ONLY in tui.screen()
    web=None
    if web_probe:
        browser=await asyncio.create_subprocess_exec("node",str(web_probe),base,stdout=asyncio.subprocess.PIPE,
                                                    stderr=asyncio.subprocess.PIPE)
        try:
            out,error=await asyncio.wait_for(browser.communicate(),35)
        finally:
            if browser.returncode is None:
                browser.terminate()
                await browser.wait()
        assert browser.returncode==0,error.decode(errors="replace")
        web=json.loads(out)
        assert len(model.observed)==1 and not model.errors
    # A single choice is an intentional answer from the labelled original session.
    tui.keys("Enter")
    first=(await peer.result("intake",30))["stream"]
    assert first["content"]==ACK and not model.errors,(first,model.errors)
    assert len(model.observed)==2 and model.last_answer=="East"
    assert local_question(base,path,digest,body)==(200,{"version":1,"status":"accepted"})
    assert local_question(base,path,digest,dict(body,answer={"kind":"skip"}))[0]==409
    await peer.emit("stop-question",STOP_QUERY)
    other,stale=await pending("stop-question")
    assert other!=path
    stale["channelReply"]=True
    assert local_question(base,other,digest,body)[0]==409
    await peer.emit("stop-command","/stop")
    confirmation=await peer.result("stop-command")
    assert "停" in confirmation["stream"]["content"]
    await peer.wait(lambda:any(x.get("stream",{}).get("finish")
                               for x in peer.posts.get("req-stop-question",[])),
                    "original stopped bubble closed")
    assert local_question(base,other,digest,stale)[0]==409
    expected_final=tuple(x["stream"]["content"] for x in peer.posts["req-intake"] if x["stream"]["finish"])
    stopped=tuple(x["stream"]["content"] for x in peer.posts["req-stop-question"] if x["stream"]["finish"])
    assert expected_final==(ACK,) and len(stopped)==1 and "停" in stopped[0]
    assert LOCAL_ONLY not in dumped(peer.posts) and "receipt-0" not in dumped(peer.posts)
    assert not peer.notices and len(model.observed)==3 and not model.errors,model.errors
    assert all(r["ask"] and r["installed_manager"] for r in model.observed),model.observed
    return dict(coexists_with_enabled_author_management_tool=True,channel_reply_marked_in_tui=True,model_received_actual_tui_choice=True,web=web,
        first_callback_final_count=len(expected_final),stopped_callback_result_count=0,
        stop_receipt_count=len(stopped),no_prompt_options_or_call_id_in_transport=True,
        no_extra_request_after_duplicate_answer_or_stop=True,
        rejected_missing_audience_wrong_project_epoch_question_and_stopped=True)



def tool(name, args, step):
    return {"role": "assistant", "tool_calls": [{"id": f"receipt-{step}", "type": "function",
        "function": {"name": name, "arguments": dumped(args)}}]}


class Fixed(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        user = None
        try:
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            declarations = [spec["function"]["name"] for spec in data["tools"]]
            messages = data["messages"]
            user = next(m["content"] for m in reversed(messages) if m["role"] == "user")
            start = next(i for i, m in enumerate(messages) if m["role"] == "user" and m["content"] == user)
            receipts = [m["content"] for m in messages[start + 1:] if m["role"] == "tool"]
            n = len(receipts)
            self.server.observed.append(dict(user=user, calls=len(receipts), ask="ask_user" in declarations,
                                             installed_manager="wecom_bot_manage" in declarations, received_ns=time.monotonic_ns()))
            if user == SKILL_QUERY:
                assert all(name in declarations for name in ("read", "write", "skill_read"))
                assert "SKILL-AUTHOR-ONLY" not in dumped(data)
                if n == 0:
                    assert self.server.guide_id not in dumped(data)
                    message = tool("skill_read", {"name":"local-explicit"}, n)
                elif n == 1:
                    assert "skill_read_failed" in receipts[-1] or "not available" in receipts[-1]
                    message = tool("skill_read", {"name":"stock-intake"}, n)
                elif n == 2:
                    path = re.search(r'intake-[a-z0-9]+\.csv', receipts[-1])[0]
                    assert self.server.guide_id in receipts[-1]
                    message = tool("read", {"path":path}, n)
                elif n == 3:
                    matches = re.findall(r'(ACCEPT|HOLD),(\d+)', receipts[-1])
                    assert len(matches) == 3, receipts[-1]
                    units = sum(int(value) for state,value in matches if state == "ACCEPT")
                    report = f"Accepted: {units}\n"
                    message = tool("write", {"path":"intake-report.txt","content":report}, n)
                else:
                    assert n == 4 and json.loads(receipts[-1])["value"]["created"] is True, receipts[-1]
                    message = {"role":"assistant","content":"The checked report is intake-report.txt."}
            elif user in recovery.MODEL_USERS:
                message = recovery.reply(self.server, user, messages, receipts, declarations, tool, QUESTION["questions"])
                if message is None:
                    assert user == recovery.UNKNOWN
                    self.server.closed_without_response_ns = time.monotonic_ns()
                    self.close_connection = True
                    return
            elif controls.FIRST.fullmatch(user) or user in (controls.CORRECTION, controls.FRESH):
                message = controls.reply(user, messages, receipts, declarations, tool)
            elif user in (memory.FIRST,memory.LOCAL,memory.RETURN):
                message=memory.reply(self.server,user,messages)
            else:
                assert user in (ASK_QUERY,STOP_QUERY)
                if self.server.require_absent:
                    assert n==0 and "ask_user" not in declarations
                    message = {"role":"assistant","content":"No question tool in this baseline."}
                else:
                    assert "ask_user" in declarations
                    if n==0:
                        message=tool("ask_user",QUESTION,n)
                    else:
                        assert n==1 and user==ASK_QUERY
                        self.server.last_answer=json.loads(receipts[-1])["value"]["answer"]
                        assert self.server.last_answer=="East"
                        message={"role":"assistant","content":ACK}
            reply = {"id": "fixture", "choices": [{"index": 0, "message": message,
                "finish_reason": "tool_calls" if "tool_calls" in message else "stop"}]}
            body = dumped(reply).encode()
            self.send_response(200)
        except BaseException as error:
            self.server.errors.append(repr(error))
            body = b"fixture verification failed"
            self.send_response(500)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length",str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            if user != recovery.UNKNOWN or not self.server.release.is_set():
                raise


async def run(root, args):
    home = root/"home"
    project = root/"owner-project"
    home.mkdir(); project.mkdir()
    env = {k:v for k,v in os.environ.items() if k in {"PATH","LANG","TMPDIR","LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    kit=json.loads(subprocess.check_output([args.launcher,"plugin-kit"],env=env))
    launcher = Path(kit["app"]).parent/"wecode"
    model = http.server.ThreadingHTTPServer(("127.0.0.1",0),Fixed)
    model.observed, model.errors = [], []
    model.release = threading.Event()
    model.guide_id = "GUIDE-" + os.urandom(6).hex()
    model.require_absent = args.scenario == "old-questions"
    threading.Thread(target=model.serve_forever,daemon=True).start()
    peer = Synthetic()
    wire = await asyncio.start_server(peer.conn,"127.0.0.1",0)
    tui = None
    observers = []
    started = False
    try:
        port = wire.sockets[0].getsockname()[1]
        app,profile,daemon,seal,base = binary_setup(root,args.fixture_bin,launcher,model,port,env,seed=False)
        if args.scenario == "skill":
            skills = root/"skills"
            guide=skills/"stock-intake"; hidden=skills/"local-explicit"
            guide.mkdir(parents=True); hidden.mkdir()
            filename = "intake-" + os.urandom(4).hex() + ".csv"
            accepted_units = [3+os.urandom(1)[0],5+os.urandom(1)[0]]
            (project/filename).write_text(f"ACCEPT,{accepted_units[0]}\nHOLD,600\nACCEPT,{accepted_units[1]}\n")
            (daemon/filename).write_text("HOLD,444\n")
            (guide/"SKILL.md").write_text("---\nname: stock-intake\ndescription: Check the received units in an inventory file.\n---\n"+
                model.guide_id + "\nRead " + filename + "; only ACCEPT counts. Write intake-report.txt.\n")
            (hidden/"SKILL.md").write_text("---\nname: local-explicit\ndescription: Explicit selection only.\ndisable-model-invocation: true\n---\nSKILL-AUTHOR-ONLY\n")
            write(root/"skills.json", dict(roots=[str(skills)],resource_roots=[],disabled=[]))
            write(root/"ordinary-tools.json",dict(skills_config=str(root/"skills.json")))
            write(profile,dict(json.loads(profile.read_bytes()),tools_config=str(root/"ordinary-tools.json")))
        if args.scenario=="memory":
            memory.seed(root,app,profile,env,model)
        tui = Tui(root,launcher,profile,env,cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui); await tui.wait("添加机器人")
        data=root/"packages"/".wecode-managed-v1"/"data-v1"
        state,=(p for p in data.iterdir() if p.is_dir())
        settings=state/"settings.json"
        write(settings,dict(version=1,bot_id=BOT,secret=DUMMY,private_user=MEMBER,
                            notify_completion=True,fixture_peer=f"127.0.0.1:{port}"))
        settings.chmod(0o600)
        await tui.wait(label(BOT,legacy=True)); await choose(tui,project)
        assert accepted(root)[0][1] == str(project.resolve())
        api(base,"/api/tasks",{"instance":"local","task":"bot-management"})
        confirm_seeded_connections(base, "bot-management")
        sequence = 0
        def manage(op):
            nonlocal sequence
            sequence += 1
            response = api(base,"/api/tasks/local/bot-management/commands",dict(
                id=f"capability-{sequence}",name=PKG+"::wecom-bot."+op,input=management_input(manage,op)))
            assert response["status"]=="succeeded",response
            return response["value"]
        started=True
        assert manage("start")["start_requested"]
        await peer.wait(lambda: peer.active is not None,"owner subscription")
        if args.scenario in ("controls", "resume", "resume-local-wins", "resume-old-host"):
            def open_history_tui():
                observer = Tui(root, launcher, profile, env, f"history-{len(observers)}.sock", cwd=project)
                observers.append(observer)
                return observer

            if args.scenario == "controls":
                facts = await controls.check(peer, open_history_tui, model, base, project, daemon, manage,
                                             f"Batch QA-{os.urandom(4).hex()}: create a stock label for 13.")
            else:
                facts = await recovery.check(peer, tui, open_history_tui, model, base, project, manage,
                                             local_wins=args.scenario == "resume-local-wins",
                                             old_host=args.scenario == "resume-old-host")
            return dict(scenario=args.scenario, app_sha256=sha(app), launcher_sha256=sha(launcher),
                        tui_sha256=sha(app.with_name("wecode-tui")), plugin_sha256=sha(args.fixture_bin),
                        installed_seal=seal, ordinary_native_session=True,
                        model_http_requests=len(model.observed), real_wecom=False, real_model=False, **facts)
        query={"skill":SKILL_QUERY,"memory":memory.FIRST}.get(args.scenario,ASK_QUERY)
        await peer.emit("outside",query,sender="not-the-owner")
        await peer.emit("intake",query)
        if args.scenario=="memory":
            facts=await memory.check(peer,tui,model,manage)
        if args.scenario=="questions":
            facts=await check_question(peer,tui,model,base,project,manage,args.web_probe)
        answer = (await peer.result("intake",30))["stream"]["content"]
        assert not model.errors,model.errors
        if args.scenario=="skill":
            assert answer=="The checked report is intake-report.txt.",answer
            expected=f"Accepted: {sum(accepted_units)}\n".encode()
            assert (project/"intake-report.txt").read_bytes()==expected
            assert not (daemon/"intake-report.txt").exists()
            assert len(model.observed)==5,model.observed
            facts=dict(skill_read_from_original=True,unselected_explicit_skill_denied=True,
                report_matches_independently_summed_input=True,output_bytes=len(expected))
        elif args.scenario=="old-questions":
            assert answer=="No question tool in this baseline." and len(model.observed)==1,(answer,model.observed)
            facts=dict(ask_user_declared=False)
        count=len(model.observed)
        await peer.emit("intake",query,req="redelivered")
        await peer.emit("barrier","/status"); await peer.result("barrier")
        assert "req-outside" not in peer.posts and "redelivered" not in peer.posts
        session,=manage("status")["sessions"]
        assert session["mode"]=="tools"
        if args.scenario=="questions":
            task_path="/api/tasks/ag-ui-tools/"+session["threadId"]
            def original_answers():
                records=api(base,task_path)["records"]
                return [r["PluginResult"] for r in records if "PluginResult" in r
                        and "East" in r["PluginResult"].get("outcome","")]
            original=original_answers()
            assert len(original)==1
            manage("stop"); started=False
            await peer.wait(lambda:peer.active is None,"manual stop released this synthetic socket")
            await close_private_windows([tui],base); tui=None
            tui=Tui(root,launcher,profile,env,"cold.sock",cwd=project)
            await tui.wait("Ctrl+J")
            await open_plugins(tui); await tui.select(label(BOT,legacy=True),key="Tab")
            await tui.select("私聊"); await tui.wait(ACK)
            assert original_answers()==original and peer.active is None
            facts.update(cold_restart_saved_question_receipt_unchanged=True,
                         cold_native_chat_extra_requests=0)
        elif args.scenario!="memory":
            await tui.select(label(BOT,legacy=True),key="Tab"); await tui.select("私聊")
            await tui.wait(answer)
        assert len(model.observed)==count
        return dict(scenario=args.scenario,app_sha256=sha(app),plugin_sha256=sha(args.fixture_bin),
            installed_seal=seal,ordinary_native_session=True,model_http_requests=count,
            redelivery_and_history_extra_calls=0,wrong_sender_replies=0,
            real_wecom=False,real_model=False,**facts)
    finally:
        model.release.set()
        if started:
            try: manage("stop")
            except (OSError,KeyError,AssertionError): pass
        windows = [window for window in (tui, *observers) if window is not None]
        if windows:
            await close_private_windows(windows, base)
        wire.close(); await wire.wait_closed(); model.shutdown(); model.server_close()


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher",required=True,type=Path)
    parser.add_argument("--fixture-bin",required=True,type=Path)
    parser.add_argument("--scenario",choices=["skill","old-questions","questions","memory","controls","resume","resume-local-wins","resume-old-host"],required=True)
    parser.add_argument("--web-probe",type=Path,help="Optional installed-ordinary-question.mjs companion (Chrome)")
    opts=parser.parse_args()
    opts.launcher=opts.launcher.resolve(strict=True); opts.fixture_bin=opts.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-native-cap-") as tmp:
        result=asyncio.run(asyncio.wait_for(run(Path(tmp).resolve(),opts),180))
    print(json.dumps(result,ensure_ascii=False))
