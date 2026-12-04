"""Credential-free candidate acceptance: real installed WeCode, installed fixture-feature author,
ordinary managed local setup, ordinary command service and supervised background. Only synthetic
loopback peers. Model fixture proves transport, authorization, tool execution and recovery, not intelligence.

python3 -B tests/installed.py --fixture-bin /absolute/wecode-wecom-bot [--launcher /path/wecode]
"""
import argparse, asyncio, base64, contextlib, csv, hashlib, http.server, json, os, pathlib, re
import select, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time
from urllib.request import ProxyHandler, Request, build_opener

HERE = pathlib.Path(__file__).resolve()
PKG = "wecode.wecom-bot"
EXT = "urn:wecode:a2a:tool-scope:v1"
MEMBER, ROOM, BOT, DUMMY = "fixture.member", "fixture.room", "fixture.bot", "synthetic-not-a-credential"
CALC, FOLLOW, GROUP, WAIT = "Reconcile inventory", "Correct the report heading", "Room-local inventory", "Wait before answering"
def dumped(x): return json.dumps(x, ensure_ascii=False, separators=(",", ":"))
def write(path,x): path.write_text(dumped(x), encoding="utf8")
def sha(path):
    with path.open("rb") as file: return hashlib.file_digest(file, "sha256").hexdigest()
def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1",0)); return sock.getsockname()[1]
def api(base,path,data=None):
    req=Request(base+path,None if data is None else dumped(data).encode(),
                headers={"Content-Type":"application/json","x-wecode-local-request":"1"})
    with build_opener(ProxyHandler({})).open(req,timeout=10) as res: return json.load(res)

def setup_tty(exe,profile):
    # Separate helper process; no fork of an active thread pool. Only generated fixture values.
    import pty
    pid,fd=pty.fork()
    if pid==0: os.execv(exe,[exe,"plugins","setup",PKG,"--profile",profile])
    expected=[("Bot ID",BOT),("Bot Secret",DUMMY),("userid",MEMBER),("chatid",ROOM),
              ("工具名","inventory_count"),("notify",""),("approve","approve")]
    try:
        buf=b"";end=time.monotonic()+25
        for word,value in expected:
            while word.encode() not in buf or "：".encode() not in buf:
                if time.monotonic()>end: raise AssertionError("local terminal setup prompt unreachable: "+word)
                if select.select([fd],[],[],0.2)[0]:
                    try: chunk=os.read(fd,4096)
                    except OSError:chunk=b""
                    if not chunk:raise AssertionError(f"setup closed at {word}: "+buf.decode(errors="replace").replace(DUMMY,"[fixture]"))
                    buf+=chunk
            buf=b"";time.sleep(.12);os.write(fd,(value+"\n").encode())
        for _ in range(225):
            done,status=os.waitpid(pid,os.WNOHANG)
            if done: assert os.waitstatus_to_exitcode(status)==0,"private setup failed"; return
            if select.select([fd],[],[],.05)[0]:
                try:buf+=os.read(fd,4096)
                except OSError:pass
        raise AssertionError("private setup did not exit: "+buf.decode(errors="replace").replace(DUMMY,"[fixture]"))
    finally:
        os.close(fd)
        try: os.kill(pid,signal.SIGKILL)
        except ProcessLookupError: pass

def author_tool(root):
    # A real narrowly scoped file operation. Source and artifact are fixed local paths, not remote input.
    request=json.loads(sys.stdin.readline())["message"]["request"]
    rows=list(csv.DictReader((root/"inventory.csv").read_text().splitlines()))
    result={"stock":sum(int(r["count"]) for r in rows if r["state"]=="active"),"records":len(rows)}
    with (root/"effects.jsonl").open("a",encoding="utf8") as log: log.write(dumped(result)+"\n")
    write(root/"inventory-result.json",result)
    print(dumped({"version":1,"message":{"kind":"result","address":request["address"],
                "outcome":{"status":"succeeded","value":result}}}),flush=True)

class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_POST(self):
        q=json.load(self.rfile) if "Content-Length" not in self.headers else json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages=q["messages"];user=next(m["content"] for m in reversed(messages) if m["role"]=="user")
        names=[t["function"]["name"] for t in q.get("tools",[])];self.server.requests.append((user,names))
        # No fixture-only task side effects here; final reply includes actual tool receipt facts.
        if user==CALC and messages[-1]["role"]!="tool":
            msg={"role":"assistant","tool_calls":[{"id":"inventory-1","type":"function",
                "function":{"name":"inventory_count","arguments":"{}"}}]};finish="tool_calls"
        else:
            if user==CALC:
                value=messages[-1]["content"]
                data=json.loads(value) if isinstance(value,str) else value
                payload=data.get("value",data)
                text="Stock: "+str(payload["stock"])+"/"+str(payload["records"])
            elif user==FOLLOW:
                assert any(m["role"]=="user" and m["content"]==CALC for m in messages)
                text="Corrected heading; earlier reconciliation retained."
            elif user==GROUP:
                assert not any(m.get("content")==CALC for m in messages),"private task leaked into group"
                text="Room task complete."
            elif user==WAIT:
                self.server.entered.set(); self.server.release.wait(20); text="late result"
            else: raise AssertionError("unexpected task")
            msg={"role":"assistant","content":text};finish="stop"
        b=dumped({"id":"fixed","choices":[{"index":0,"message":msg,"finish_reason":finish}]}).encode()
        self.send_response(200);self.send_header("Content-Type","application/json");self.send_header("Content-Length",str(len(b)));self.end_headers()
        try:self.wfile.write(b)
        except (BrokenPipeError,ConnectionResetError):pass

class Synthetic:
    """Tiny bounded server for fixture RFC6455 TEXT frames; production uses tungstenite TLS."""
    def __init__(self):
        self.clients=set();self.active=None;self.auths=0;self.posts={};self.chunks=bytearray();self.notices=[]
        self.error=None;self.last_ack=None
    async def send(self,w,obj,opcode=1):
        b=(dumped(obj).encode() if opcode==1 else obj);n=len(b)
        assert n<=1048576
        h=bytes([128|opcode,n]) if n<126 else bytes([128|opcode,126])+struct.pack("!H",n) if n<65536 else bytes([128|opcode,127])+struct.pack("!Q",n)
        w.write(h+b);await w.drain()
    async def conn(self,r,w):
        self.clients.add(w)
        try:
            head=(await r.readuntil(b"\r\n\r\n")).decode().split("\r\n");hdr=dict((k.strip().lower(),v.strip()) for k,v in (x.split(":",1) for x in head[1:] if ":" in x))
            assert head[0].startswith("GET / ")
            key=base64.b64encode(hashlib.sha1((hdr["sec-websocket-key"]+"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest())
            w.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: "+key+b"\r\n\r\n");await w.drain()
            while True:
                a,b=await r.readexactly(2);op=a&15;n=b&127
                assert a&128 and b&128
                if n==126:n=struct.unpack("!H",await r.readexactly(2))[0]
                if n==127:n=struct.unpack("!Q",await r.readexactly(8))[0]
                assert n<=1048576;mask=await r.readexactly(4);raw=await r.readexactly(n);raw=bytes(c^mask[i%4] for i,c in enumerate(raw))
                if op==8:return
                if op==9:await self.send(w,raw,10);continue
                assert op==1
                d=json.loads(raw);cmd=d["cmd"];rid=d["headers"]["req_id"];reply={"headers":{"req_id":rid},"errcode":0}
                if cmd=="aibot_subscribe":
                    assert d["body"]=={"bot_id":BOT,"secret":DUMMY}; self.auths+=1; self.active=w
                elif cmd=="aibot_send_msg":self.notices.append(d["body"])
                elif cmd=="aibot_respond_msg":
                    self.posts.setdefault(rid,[]).append(d["body"])
                elif cmd=="aibot_upload_media_init":
                    assert d["body"]["type"]=="file";reply["body"]={"upload_id":"up1"};self.chunks.clear()
                elif cmd=="aibot_upload_media_chunk":
                    assert d["body"]["upload_id"]=="up1";self.chunks.extend(base64.b64decode(d["body"]["base64_data"],validate=True))
                elif cmd=="aibot_upload_media_finish":reply["body"]={"media_id":"owned1","type":"file"}
                else:assert cmd=="ping",cmd
                await self.send(w,reply);self.last_ack=rid
        except (asyncio.IncompleteReadError,ConnectionError): pass
        except BaseException as e:
            if not isinstance(e,asyncio.CancelledError):self.error=repr(e)
        finally:
            if self.active is w:self.active=None
            self.clients.discard(w);w.close()
    async def emit(self,msg,text,req=None,group=None,sender=MEMBER):
        req=req or "req-"+msg
        body={"aibotid":BOT,"from":{"userid":sender},"msgid":msg,"chattype":"group" if group else "single",
              "msgtype":"text","text":{"content":text},"create_time":int(time.time())}
        if group:body["chatid"]=group
        await self.send(self.active,{"cmd":"aibot_msg_callback","headers":{"req_id":req},"body":body});return req
    async def wait(self,predicate,what,timeout=20):
        end=time.monotonic()+timeout
        while not predicate():
            assert not self.error,self.error
            if time.monotonic()>end:raise AssertionError("timeout: "+what)
            await asyncio.sleep(.035)
    async def result(self,msg):
        await self.wait(lambda:"req-"+msg in self.posts,"reply for "+msg)
        return self.posts["req-"+msg][-1]

def run(cmd,env):
    cp=subprocess.run([str(v) for v in cmd],env=env,capture_output=True,text=True,timeout=40)
    if cp.returncode:raise AssertionError(f"fixture command {pathlib.Path(cmd[0]).name} failed: "+(cp.stdout+cp.stderr)[-2400:].replace(DUMMY,"[fixture]"))
    return cp.stdout
def binary_setup(root,fixture,launcher,model,wsport,env):
    app=pathlib.Path(json.loads(run([launcher,"plugin-kit"],env))["app"]);assert app.is_file()
    work=root/"work";work.mkdir();(work/"inventory.csv").write_text("bin,count,state\nA,8,active\nB,7,retired\nC,5,active\n")
    tools=root/"tools.json"
    spec=lambda name:{"name":name,"parameters":{"type":"object","properties":{}},
        "executable":sys.executable,"args":[str(HERE),"--tool",str(work)]}
    write(tools,{"allow_local_a2a_requests":True,"tools":[spec("inventory_count"),spec("owner_private_tool")]})
    env["WECODE_A2A_TOOLS"]=str(tools)
    store=root/"packages";db=root/"selection.db";pack=root/"candidate";shutil.copytree(HERE.parents[1]/"package",pack)
    exe=pack/json.loads((pack/"plugin.json").read_bytes())["entry"];shutil.copy2(fixture,exe);exe.chmod(0o755)
    run([app,"plugin-packages","init-managed",store],env)
    seal=json.loads(run([app,"plugin-packages","install",store,pack],env))["sha256"]
    choice=root/"selection.json";write(choice,{"instance":"local","enabled":[{"id":PKG,"version":"0.1.0"}],"providers":[]})
    run([app,"plugin-instances","save",db,0,choice,"--store",store],env)
    hostport=port();profile=root/"config.json";write(profile,{"working_directory":str(work),"web_directory":str(app.parent/"web/dist"),"port":hostport,
         "plugins":{"instance":"local","instances_db":str(db),"package_store":str(store)},
         "providers":{"fixed":{"base_url":f"http://127.0.0.1:{model.server_port}/v1","protocol":"openai-chat","credential_source":"none","stream":False,"models":["stock-counter"]}},"default_model":"fixed:stock-counter"})
    profile.chmod(0o600)
    run([sys.executable,HERE,"--tty",launcher,profile],env)
    # This test-only field is not understood by production. For the synthetic account only,
    # set the loopback peer AFTER ordinary no-echo local setup, BEFORE authorization to connect.
    hits=[p for p in root.rglob("settings.json") if json.loads(p.read_bytes()).get("bot_id")==BOT];assert len(hits)==1
    state=json.loads(hits[0].read_bytes());state["fixture_peer"]=f"127.0.0.1:{wsport}";write(hits[0],state);hits[0].chmod(0o600)
    return app,profile,work,seal,"http://127.0.0.1:"+str(hostport)

async def exercise(root,args):
    model=http.server.ThreadingHTTPServer(("127.0.0.1",0),Model);model.requests=[];model.entered=threading.Event();model.release=threading.Event()
    threading.Thread(target=model.serve_forever,daemon=True).start()
    ws=Synthetic();server=await asyncio.start_server(ws.conn,"127.0.0.1",0)
    env={k:v for k,v in os.environ.items() if k in {"PATH","LANG","LC_ALL","TMPDIR","SystemRoot"}}
    home=root/"home";home.mkdir();env.update(HOME=str(home),PYTHONDONTWRITEBYTECODE="1")
    # Determine real bundle using installed executable, not during setup by its path-derived home.
    launcher=pathlib.Path(json.loads(subprocess.check_output([args.launcher,"plugin-kit"]))["app"]).parent/"wecode"
    host=None;log=None
    try:
        app,profile,work,seal,base=binary_setup(root,args.fixture_bin,launcher,model,server.sockets[0].getsockname()[1],env)
        log=(root/"service.log").open("ab")
        async def start_host():
            p=subprocess.Popen([launcher,"serve","--profile",profile],env=env,stdin=subprocess.DEVNULL,stdout=log,stderr=log)
            try:
                for _ in range(240):
                    assert p.poll() is None,"host ended during startup"
                    try:
                        card=api(base,"/.well-known/agent-card.json")
                        assert any(e["uri"]==EXT for e in card["capabilities"].get("extensions",[])),"installed host lacks scoped public A2A"
                        return p
                    except OSError:await asyncio.sleep(.05)
                raise AssertionError("host unavailable")
            except BaseException:
                p.terminate();p.wait(timeout=15);raise
        def command(op,n):
            v=api(base,"/api/tasks/local/bot-management/commands",{"id":"cmd-"+str(n),"name":PKG+"::wecom-bot."+op,"input":{}})
            assert v["status"]=="succeeded",(op,v);return v["value"]
        host=await start_host();api(base,"/api/tasks",{"instance":"local","task":"bot-management"})
        before=command("status",1);assert before["configured"] and not before["running"] and ws.auths==0
        assert command("start",2)["start_requested"]
        await ws.wait(lambda:ws.active is not None,"supervised WebSocket subscribe")
        await ws.emit("denied","never submit",sender="unauthorized")
        await ws.emit("bad-room","never submit",group="unapproved.room")
        await ws.emit("one",CALC);r=await ws.result("one");assert r["stream"]["finish"] and r["stream"]["content"]=="Stock: 13/3",r
        assert json.loads((work/"inventory-result.json").read_bytes())=={"stock":13,"records":3}
        await ws.emit("one",CALC,req="duplicate-1");await ws.emit("one","modified",req="conflict-1")
        await ws.emit("status1","/status");t=(await ws.result("status1"))["stream"]["content"]
        tid=re.search(r"原任务：([\w-]+)",t).group(1)
        read=api(base,"/a2a/rpc",{"id":1,"jsonrpc":"2.0","method":"GetTask","params":{"id":tid}})["result"]
        assert read["id"]==tid and read["status"]["state"]=="TASK_STATE_COMPLETED" and len(model.requests)==2
        await ws.emit("file","/file");file=await ws.result("file");assert file=={"msgtype":"file","file":{"media_id":"owned1"}} and ws.chunks==b"Stock: 13/3"
        await ws.emit("two",FOLLOW);assert "earlier" in (await ws.result("two"))["stream"]["content"]
        await ws.emit("group",GROUP,group=ROOM);assert (await ws.result("group"))["stream"]["content"]=="Room task complete."
        await ws.emit("wait",WAIT);await ws.wait(model.entered.is_set,"working model request")
        await ws.emit("cancel","/stop");cancel=(await ws.result("cancel"))["stream"]["content"];assert "已停止" in cancel,cancel
        model.release.set();await ws.wait(lambda:"req-wait" in ws.posts,"original task observed Stop")
        assert all(v.get("stream",{}).get("content")!="late result" for arr in ws.posts.values() for v in arr)
        assert command("stop",3)["background_disabled"];await ws.wait(lambda:ws.active is None,"managed Stop closed original connection")
        calls=len(model.requests);baseline_effects=(work/"effects.jsonl").read_text().splitlines();assert len(baseline_effects)==1
        assert not any(ident in ws.posts for ident in ("req-denied","req-bad-room","duplicate-1","conflict-1"));assert calls==5,model.requests
        assert all(names==["inventory_count"] for _,names in model.requests),model.requests
        host.terminate();host.wait(15);host=None
        host=await start_host()
        cold=api(base,"/a2a/rpc",{"id":2,"jsonrpc":"2.0","method":"GetTask","params":{"id":tid}})["result"]
        assert cold==read and len(model.requests)==calls
        assert command("start",4)["start_requested"];await ws.wait(lambda:ws.auths==2,"cold channel re-enabled")
        await ws.emit("one",CALC,req="duplicate-cold");await ws.emit("status-cold","/status");rc=await ws.result("status-cold")
        assert "已停止" in rc["stream"]["content"]
        assert "duplicate-cold" not in ws.posts and len(model.requests)==calls and (work/"effects.jsonl").read_text().splitlines()==baseline_effects
        command("stop",5);await ws.wait(lambda:ws.active is None,"final stop");assert ws.notices==[]
        return {"evidence":"installed scoped bot, synthetic WeCom and fixed HTTP model","host_app_sha256":sha(app),"launcher_sha256":sha(launcher),
            "fixture_author_sha256":sha(args.fixture_bin),"installed_author_seal":seal,"model_http_requests":calls,"model_tool_lists":[names for _,names in model.requests],
            "verified_artifact":{"stock":13,"records":3},"physical_tool_writes":len(baseline_effects),"acked_file_bytes":len(ws.chunks),
            "websocket_subscriptions":ws.auths,"denied_remote_tasks":0,"private_group_contexts_separate":True,"public_task_get_cold_equal":cold==read,
            "late_response_delivered":False,"cold_redelivery_extra_requests":0,"real_wecom":False,"real_model":False}
    finally:
        model.release.set()
        if host and host.poll() is None:
            host.terminate()
            try: host.wait(12)
            except subprocess.TimeoutExpired:host.kill();host.wait(5)
        if log:log.close()
        server.close();await server.wait_closed()
        for w in tuple(ws.clients):w.close()
        model.shutdown();model.server_close()

def main():
    if sys.argv[1:2]==["--tool"]:author_tool(pathlib.Path(sys.argv[2]));return
    if sys.argv[1:2]==["--tty"]:setup_tty(sys.argv[2],sys.argv[3]);return
    cli=argparse.ArgumentParser(description=__doc__);cli.add_argument("--fixture-bin",type=pathlib.Path,required=True);cli.add_argument("--launcher",default="wecode");cli.add_argument("--evidence",type=pathlib.Path);a=cli.parse_args()
    a.fixture_bin=a.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-bot-installed-") as d:
        result=asyncio.run(asyncio.wait_for(exercise(pathlib.Path(d).resolve(),a),110))
    if a.evidence:
        with a.evidence.open("x") as f:f.write(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
    print(dumped(result))
if __name__=="__main__": main()
