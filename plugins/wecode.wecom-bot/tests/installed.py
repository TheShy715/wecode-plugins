"""Credential-free candidate acceptance: real installed WeCode, installed fixture-feature author,
ordinary managed local setup, ordinary command service and supervised background. Only synthetic
loopback peers. Model fixture proves transport, authorization, tool execution and recovery, not intelligence.

python3 -B tests/installed.py --fixture-bin /absolute/wecode-wecom-bot [--launcher /path/wecode]
"""
import argparse, asyncio, base64, contextlib, csv, hashlib, http.server, json, os, pathlib
import select, shutil, signal, socket, sqlite3, ssl, struct, subprocess, sys, tempfile, threading, time, zlib
from urllib.request import ProxyHandler, Request, build_opener

HERE = pathlib.Path(__file__).resolve()
PKG = "wecode.wecom-bot"
EXT = "urn:wecode:a2a:tool-scope:v1"
MEMBER, ROOM, BOT, DUMMY = "fixture.member", "fixture.room", "fixture.bot", "synthetic-not-a-credential"
CALC, FOLLOW, GROUP, WAIT = "Reconcile inventory", "Correct the report heading", "Room-local inventory", "Wait before answering"
# OpenSSL fixture vector, no commercial media or credential.
TILE = "Inspect the tile pixels"
MEDIA = "https://media.wecode.test"
TEST_KEY = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="
CIPHERTEXT = base64.b64decode("vvnZzQwwP9hfNIvc8y0ib+opZWWCWbvH2U2hcO1Lvzq31JTU+IyVANB4CTfs5DYNdknnsIMbuIi3hXvvNrFpCvK/EoczzQM2UZVDUqT4g/5OtMhIe2O3ya1hPhyM6P+a")
TILE_SHA = "6c54d5b23a761aa92da26a45323650a806dee032e1670974e7d48bb0d3c2832a"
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

def row_target(row, operation):
    # Historical fixture binaries retain their original input contract.
    if operation == "status" or "connection_ref" not in row:
        return {"bot_key": row["bot_key"]}
    return {"connection_ref": row["connection_ref"]}


def management_input(command, operation, bot=None):
    if operation == "status":
        return {"bot_key": bot} if bot else {}
    if operation not in ("start", "stop", "rename", "unbind"):
        return {}
    row, = [row for row in command("list")["bots"] if row.get("configured")
            and (bot is None or bot == row["bot_key"])]
    return row_target(row, operation)


def confirm_seeded_connections(base, task):
    # Explicitly adopt hand-seeded v1 test connections through the installed
    # management action, never by mutating their state files in this helper.
    rows = api(base, f"/api/instances/local/plugin-management/{PKG}")["rows"]
    for i, row in enumerate(rows):
        for action in row["actions"]:
            if action["id"] == "confirm_current":
                response = api(base, f"/api/tasks/local/{task}/commands", {
                    "id": f"confirm-seeded-{i}", "name": action["name"], "input": action["input"],
                })
                assert response["status"] == "succeeded", response


def setup_tty(exe,profile,media_origin="",bot=BOT):
    # Separate helper process; no fork of an active thread pool. Only generated fixture values.
    import pty
    pid,fd=pty.fork()
    if pid==0: os.execv(exe,[exe,"plugins","setup",PKG,"--profile",profile])
    expected=[("输入一个数字","3"),("Bot ID",bot),("Bot Secret",DUMMY),("userid",MEMBER),("chatid",ROOM),
              ("工具名","inventory_count"),("HTTPS",media_origin),("notify",""),("approve","approve")]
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
            if done: assert os.waitstatus_to_exitcode(status)==0, "private setup failed: "+buf.decode(errors="replace").replace(DUMMY,"[fixture]"); return
            if select.select([fd],[],[],.05)[0]:
                try:buf+=os.read(fd,4096)
                except OSError:pass
        raise AssertionError("private setup did not exit: "+buf.decode(errors="replace").replace(DUMMY,"[fixture]"))
    finally:
        os.close(fd)
        try: os.kill(pid,signal.SIGKILL)
        except ProcessLookupError: pass

def tui_fixture(exe,profile):
    """Own a real native TUI; wait for the harness's quit request, then reap."""
    import pty, fcntl, termios
    pid,fd=pty.fork()
    if pid==0:
        os.chdir(pathlib.Path(profile).parent/"work")
        os.execv(exe,[exe,"--profile",profile])
    try:
        fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack("HHHH",36,120,0,0))
        quit_requested=False
        while True:
            done,status=os.waitpid(pid,os.WNOHANG)
            if done:
                assert quit_requested,"TUI exited during fixture"
                assert os.waitstatus_to_exitcode(status)==0,"TUI did not exit cleanly"
                return
            ready=select.select([fd]+([] if quit_requested else [sys.stdin.buffer]),[],[],.1)[0]
            if sys.stdin.buffer in ready:
                sys.stdin.buffer.read(1)
                quit_requested=True
                os.write(fd,b"\x11")
            if fd in ready:
                try:os.read(fd,8192)
                except OSError: pass
    finally:
        os.close(fd)
        try:os.kill(pid,signal.SIGTERM)
        except ProcessLookupError:pass

def author_tool(root):
    # A real narrowly scoped file operation. Source and artifact are fixed local paths, not remote input.
    request=json.loads(sys.stdin.readline())["message"]["request"]
    rows=list(csv.DictReader((root/"inventory.csv").read_text().splitlines()))
    result={"stock":sum(int(r["count"]) for r in rows if r["state"]=="active"),"records":len(rows)}
    with (root/"effects.jsonl").open("a",encoding="utf8") as log: log.write(dumped(result)+"\n")
    write(root/"inventory-result.json",result)
    print(dumped({"version":1,"message":{"kind":"result","address":request["address"],
                "outcome":{"status":"succeeded","value":result}}}),flush=True)

class MediaServer(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_GET(self):
        assert self.path=="/asset" and self.headers.get("Host")=="media.wecode.test"
        data=getattr(self.server,"ciphertext",CIPHERTEXT)
        self.server.fetches+=1
        hold=getattr(self.server,"hold_response",None)
        if hold is not None:
            assert hold.wait(8), "controlled download reached no release"
        self.send_response(200);self.send_header("Content-Length",str(len(data)))
        self.end_headers();self.wfile.write(data)

def serve_tls(root):
    # Ephemeral per-run authority, strict DNS SAN; never install a test CA in the system.
    def sslcmd(*a):subprocess.run(["openssl",*a],cwd=root,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True,timeout=15)
    sslcmd("req","-x509","-newkey","rsa:2048","-nodes","-keyout","root.key","-out","root.pem","-days","1","-subj","/CN=WeCode fixture CA","-addext","basicConstraints=critical,CA:TRUE","-addext","keyUsage=critical,keyCertSign,cRLSign","-addext","subjectKeyIdentifier=hash")
    sslcmd("req","-new","-newkey","rsa:2048","-nodes","-keyout","leaf.key","-out","leaf.csr","-subj","/CN=media.wecode.test")
    (root/"leaf.ext").write_text("subjectAltName=DNS:media.wecode.test\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid,issuer\nsubjectKeyIdentifier=hash\n")
    sslcmd("x509","-req","-in","leaf.csr","-CA","root.pem","-CAkey","root.key","-CAcreateserial","-days","1","-extfile","leaf.ext","-out","leaf.pem")
    server=http.server.ThreadingHTTPServer(("127.0.0.1",0),MediaServer)
    ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);ctx.load_cert_chain(root/"leaf.pem",root/"leaf.key")
    server.socket=ctx.wrap_socket(server.socket,server_side=True);server.fetches=0
    threading.Thread(target=server.serve_forever,daemon=True).start();return server

def tile_receipt(content,request,expected_caption=TILE):
    chunks=[p for p in content if p.get("type")=="image_url"]
    caption=[p["text"] for p in content if p.get("type")=="text"]
    assert len(chunks)==1 and (expected_caption is None or any(expected_caption in t for t in caption))
    assert MEDIA not in dumped(request) and TEST_KEY not in dumped(request)
    img=chunks[0]["image_url"]["url"];prefix="data:image/png;base64,";assert img.startswith(prefix)
    raw=base64.b64decode(img[len(prefix):],validate=True)
    assert hashlib.sha256(raw).hexdigest()==TILE_SHA
    # The verified 2x1 raw fixture has one RGB scanline with filter None.
    assert struct.unpack("!II",raw[16:24])==(2,1)
    start=raw.index(b"IDAT");n=int.from_bytes(raw[start-4:start],"big")
    scan=zlib.decompress(raw[start+4:start+4+n]);assert scan==bytes([0,255,0,0,0,0,255])
    return {"sha256":TILE_SHA,"width":2,"height":1,"rgb":scan[1:].hex()}

class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_POST(self):
        q=json.load(self.rfile) if "Content-Length" not in self.headers else json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages=q["messages"];user=next(m["content"] for m in reversed(messages) if m["role"]=="user")
        if isinstance(user,list):
            self.server.images.append(tile_receipt(user,q));user=TILE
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
            elif user==TILE:text="Tile: 2x1 red-blue."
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
    def __init__(self,bot=BOT):
        self.bot=bot
        self.clients=set();self.active=None;self.auths=0;self.posts={};self.chunks=bytearray();self.notices=[]
        self.error=None;self.last_ack=None;self.reject_auth=False;self.rejected=0
        self.expected_secret=DUMMY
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
                elif n==127:n=struct.unpack("!Q",await r.readexactly(8))[0]
                assert n<=1048576;mask=await r.readexactly(4);raw=await r.readexactly(n);raw=bytes(c^mask[i%4] for i,c in enumerate(raw))
                if op==8:return
                if op==9:await self.send(w,raw,10);continue
                assert op==1
                d=json.loads(raw);cmd=d["cmd"];rid=d["headers"]["req_id"];reply={"headers":{"req_id":rid},"errcode":0}
                if cmd=="aibot_subscribe":
                    assert d["body"]=={"bot_id":self.bot,"secret":self.expected_secret}
                    if self.reject_auth:
                        reply["errcode"]=40001; self.rejected+=1
                    else:
                        self.auths+=1; self.active=w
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
    async def emit(self,msg,text,req=None,group=None,sender=MEMBER,image=False,file=False):
        req=req or "req-"+msg
        body={"aibotid":self.bot,"from":{"userid":sender},"msgid":msg,"chattype":"group" if group else "single",
              "msgtype":"text","text":{"content":text},"create_time":int(time.time())}
        if file:
            del body["text"];body.update(msgtype="file",file={"url":MEDIA+"/asset","aeskey":TEST_KEY,"filename":"not-opened.bin"})
        if image:
            del body["text"];body.update(msgtype="mixed",mixed={"msg_item":[{"msgtype":"image","image":{"url":MEDIA+"/asset","aeskey":TEST_KEY}},{"msgtype":"text","text":{"content":text}}]})
        if group:body["chatid"]=group
        await self.send(self.active,{"cmd":"aibot_msg_callback","headers":{"req_id":req},"body":body});return req
    async def wait(self,predicate,what,timeout=20):
        end=time.monotonic()+timeout
        while not predicate():
            assert not self.error,self.error
            if time.monotonic()>end:raise AssertionError("timeout: "+what)
            await asyncio.sleep(.035)
    async def result(self,msg,timeout=20):
        def terminal():
            return next((p for p in self.posts.get("req-"+msg,[]) if p.get("msgtype")!="stream" or p["stream"]["finish"]),None)
        await self.wait(terminal,"final reply for "+msg,timeout)
        return terminal()

def run(cmd,env):
    cp=subprocess.run([str(v) for v in cmd],env=env,capture_output=True,text=True,timeout=40)
    if cp.returncode:raise AssertionError(f"fixture command {pathlib.Path(cmd[0]).name} failed: "+(cp.stdout+cp.stderr)[-2400:].replace(DUMMY,"[fixture]"))
    return cp.stdout
def binary_setup(root,fixture,launcher,model,wsport,env,media=None,seed=True):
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
    choice=root/"selection.json";write(choice,{"instance":"local","enabled":[{"id":PKG,"version":json.loads((pack/"plugin.json").read_bytes())["version"]}],"providers":[]})
    run([app,"plugin-instances","save",db,0,choice,"--store",store],env)
    hostport=port();profile=root/"config.json";write(profile,{"working_directory":str(work),"web_directory":str(app.parent/"web/dist"),"port":hostport,
         "plugins":{"instance":"local","instances_db":str(db),"package_store":str(store)},
         "providers":{"fixed":{"base_url":f"http://127.0.0.1:{model.server_port}/v1","protocol":"openai-chat","credential_source":"none","image_input":True,"stream":False,"models":["stock-counter"]}},"default_model":"fixed:stock-counter"})
    profile.chmod(0o600)
    if not seed:
        return app,profile,work,seal,f"http://127.0.0.1:{hostport}"
    run([sys.executable,HERE,"--tty",launcher,profile,MEDIA if media else ""],env)
    # This test-only field is not understood by production. For the synthetic account only,
    # set the loopback peer AFTER ordinary no-echo local setup, BEFORE authorization to connect.
    hits=[p for p in root.rglob("settings.json") if json.loads(p.read_bytes()).get("bot_id")==BOT];assert len(hits)==1
    state=json.loads(hits[0].read_bytes());state["fixture_peer"]=f"127.0.0.1:{wsport}"
    if media:state.update(fixture_media_peer=f"127.0.0.1:{media.server_port}",fixture_media_ca=(root/"root.pem").read_text())
    write(hits[0],state);hits[0].chmod(0o600)
    return app,profile,work,seal,"http://127.0.0.1:"+str(hostport)

async def exercise(root,args):
    model=http.server.ThreadingHTTPServer(("127.0.0.1",0),Model);model.requests=[];model.images=[];model.entered=threading.Event();model.release=threading.Event()
    threading.Thread(target=model.serve_forever,daemon=True).start()
    ws=Synthetic();server=await asyncio.start_server(ws.conn,"127.0.0.1",0)
    env={k:v for k,v in os.environ.items() if k in {"PATH","LANG","LC_ALL","TMPDIR","SystemRoot"}}
    home=root/"home";home.mkdir();env.update(HOME=str(home),PYTHONDONTWRITEBYTECODE="1")
    # Determine real bundle using installed executable, not during setup by its path-derived home.
    launcher=pathlib.Path(json.loads(subprocess.check_output([args.launcher,"plugin-kit"]))["app"]).parent/"wecode"
    host=None;log=None;media=serve_tls(root) if args.with_png or args.expect_no_png else None
    try:
        app,profile,work,seal,base=binary_setup(root,args.fixture_bin,launcher,model,server.sockets[0].getsockname()[1],env,media)
        if args.no_model:
            configured=json.loads(profile.read_bytes())
            configured.pop("providers");configured.pop("default_model")
            write(profile,configured)
        log=(root/"service.log").open("ab")
        async def start_host():
            argv=([sys.executable,HERE,"--tui",launcher,profile] if args.auto
                  else [launcher,"serve","--profile",profile])
            p=subprocess.Popen(argv,env={**env,"TERM":"xterm-256color"},stdin=subprocess.PIPE if args.auto else subprocess.DEVNULL,stdout=log,stderr=log)
            try:
                for _ in range(240):
                    assert p.poll() is None,"host ended during startup"
                    try:
                        card=api(base,"/.well-known/agent-card.json")
                        assert any(e["uri"]==EXT for e in card["capabilities"].get("extensions",[])),"installed host lacks scoped public A2A"
                        if media:
                            advertises=any(s["id"]=="scoped-inline-png" and "image/png" in s["inputModes"] for s in card["skills"])
                            assert advertises!=args.expect_no_png,"unexpected installed host image capability"
                        return p
                    except OSError:await asyncio.sleep(.05)
                raise AssertionError("host unavailable")
            except BaseException:
                p.terminate();p.wait(timeout=15);raise
        listing = 0
        def command(op,n,inp=None):
            nonlocal listing
            def list_for_target(request):
                nonlocal listing
                listing += 1
                return command(request, "list-" + str(listing), {})
            if inp is None:
                inp = management_input(list_for_target, op)
            v=api(base,"/api/tasks/local/bot-management/commands",{"id":"cmd-"+str(n),"name":PKG+"::wecom-bot."+op,"input":inp or {}})
            assert v["status"]=="succeeded",(op,v);return v["value"]
        host=await start_host();api(base,"/api/tasks",{"instance":"local","task":"bot-management"})
        before=command("status",1);assert before["configured"] and not before["running"] and ws.auths==0
        assert command("start",2)["start_requested"]
        await ws.wait(lambda:ws.active is not None,"supervised WebSocket subscribe")
        if args.feedback:
            # A host-admitted but deliberately blocked model must produce a real wire indicator
            # before its result exists, then replace it on the same callback and stream.
            await ws.emit("outside","ignored",sender="not-authorized")
            started=time.monotonic()
            await ws.emit("slow",WAIT)
            await ws.wait(model.entered.is_set,"held real host request")
            await ws.wait(lambda:ws.posts.get("req-slow"),"nonterminal progress",3)
            first_ms=round((time.monotonic()-started)*1000)
            opened,=ws.posts["req-slow"]
            assert opened["stream"]["finish"] is False and "正在处理" in opened["stream"]["content"]
            assert not model.release.is_set()
            await ws.emit("slow",WAIT,req="slow-duplicate")
            await ws.emit("check","/status")
            assert (await ws.result("check"))["stream"]["content"] == "WeCode 正在处理…"
            assert len(ws.posts["req-check"])==1 and "slow-duplicate" not in ws.posts
            # Cross the old 15-second cutoff while the callback is still valid.
            await asyncio.sleep(max(0,16-(time.monotonic()-started)))
            assert ws.posts["req-slow"]==[opened] and not ws.notices
            model.release.set()
            final=await ws.result("slow")
            assert ws.posts["req-slow"]==[opened,final] and final["stream"]=={
                "id":opened["stream"]["id"],"content":"late result","finish":True}
            await ws.emit("slow",WAIT,req="slow-again")
            await ws.emit("barrier","/status");await ws.result("barrier")
            assert not any(k in ws.posts for k in ["req-outside","slow-duplicate","slow-again"])
            assert len(model.requests)==1 and not ws.notices
            command("stop",3);await ws.wait(lambda:ws.active is None,"stopped")
            return {"scope":"installed macOS host + managed fixture plugin; synthetic WebSocket and fixed model",
                    "hostAppSha256":sha(app),"fixtureAuthorSha256":sha(args.fixture_bin),"installedSeal":seal,
                    "firstVisibleWireUpdateMs":first_ms,"heldModelSeconds":16,"sameCallbackAndStreamId":True,
                    "wireFinishFlags":[False,True],"originalModelRequests":1,"duplicateFrames":0,
                    "proactiveMessages":0,"deniedSenderReplies":0,"realWeCom":False,"realModel":False}
        if args.no_model:
            await ws.emit("no-model-first","hello")
            reply=await ws.result("no-model-first")
            assert reply["stream"]["finish"] and "没有可用的默认模型" in reply["stream"]["content"]
            assert ws.posts["req-no-model-first"]==[reply]
            ledger=next(root.rglob("events.sqlite"))
            with sqlite3.connect(ledger.as_uri()+"?mode=ro",uri=True) as db:
                assert db.execute("SELECT state,task FROM bot_inbox WHERE action='submit'").fetchall()==[("model_unavailable",None)]
                assert db.execute("SELECT newest FROM bot_scopes").fetchall()==[(None,)]
            assert not model.requests and not (work/"effects.jsonl").exists()
            command("stop",3);await ws.wait(lambda:ws.active is None,"no-model bot stopped")
            return {"hostAppSha256":sha(app),"fixtureAuthorSha256":sha(args.fixture_bin),
                    "clearMissingDefaultModelReply":True,"definiteRefusalNoTask":True,
                    "conversationUnblocked":True,"modelRequests":0,"realWeCom":False}
        if args.dual or args.auto:
            peer_b=Synthetic("second.fixture.bot")
            server_b=await asyncio.start_server(peer_b.conn,"127.0.0.1",0)
            try:
                run([sys.executable,HERE,"--tty",launcher,profile,"",peer_b.bot],env)
                b_settings=next(p for p in root.rglob("settings.json") if json.loads(p.read_bytes()).get("bot_id")==peer_b.bot)
                b_config=json.loads(b_settings.read_bytes())
                b_config["fixture_peer"]="127.0.0.1:"+str(server_b.sockets[0].getsockname()[1])
                write(b_settings,b_config)
                rows=command("list",10)["bots"];assert len(rows)==2 and ws.active is not None
                assert all(x not in dumped(rows) for x in (BOT,peer_b.bot,DUMMY,MEMBER))
                a,b=sorted(rows,key=lambda r:not r["start_requested"])
                assert a["start_requested"] and not b["start_requested"]
                def targeted(op,num,row):return command("manage",num,{"operation":op,**row_target(row, op)})
                assert targeted("start",11,b)["start_requested"]
                await peer_b.wait(lambda:peer_b.active is not None,"simultaneous second connection")
                assert ws.active is not None
                if args.auto:
                    host.stdin.write(b"q");host.stdin.flush()
                    assert host.wait(10)==0
                    host=None
                    assert ws.active is not None and peer_b.active is not None
                await asyncio.gather(ws.emit("same-id",CALC),peer_b.emit("same-id",GROUP))
                replies=await asyncio.gather(ws.result("same-id"),peer_b.result("same-id"))
                assert [r["stream"]["content"] for r in replies]==["Stock: 13/3","Room task complete."]
                assert json.loads((work/"inventory-result.json").read_bytes())=={"stock":13,"records":3}
                await asyncio.gather(ws.emit("scope","/status"),peer_b.emit("scope","/status"))
                scopes=await asyncio.gather(ws.result("scope"),peer_b.result("scope"))
                assert [r["stream"]["content"] for r in scopes] == ["已完成。\nStock: 13/3", "已完成。\nRoom task complete."]
                observed={row["bot_key"]:row["sessions"] for row in command("list",40)["bots"]}
                task_ids=[observed[row["bot_key"]][0]["runId"] for row in (a,b)]
                tasks=[api(base,"/a2a/rpc",{"id":i,"jsonrpc":"2.0","method":"GetTask","params":{"id":tid}})["result"] for i,tid in enumerate(task_ids)]
                assert len({r["contextId"] for r in tasks})==2 and len(set(task_ids))==2
                assert observed[a["bot_key"]]==[{"name":"私聊","mode":"a2a","threadId":tasks[0]["contextId"],"runId":task_ids[0]}]
                assert observed[b["bot_key"]]==[{"name":"私聊","mode":"a2a","threadId":tasks[1]["contextId"],"runId":task_ids[1]}]
                assert targeted("stop",12,a)["background_disabled"]
                await ws.wait(lambda:ws.active is None,"first bot independently stopped")
                assert peer_b.active is not None and targeted("status",13,b)["phase"]=="online"
                await peer_b.emit("still-live","/status")
                assert (await peer_b.result("still-live"))["stream"]["content"] == "已完成。\nRoom task complete."
                calls=len(model.requests)
                ws.reject_auth=True
                assert targeted("start",15,a)["start_requested"]
                await ws.wait(lambda:ws.rejected==1,"first bot rejected by its upstream")
                # Request IDs are durable: each status read must use a fresh ID.
                revoke_check=100
                def current_rejection():
                    nonlocal revoke_check
                    revoke_check+=1
                    value=targeted("status",revoke_check,a)
                    return value["phase"]=="unauthorized" and not value["start_requested"]
                await ws.wait(current_rejection,"first bot's desired state retired on real rejection")
                assert peer_b.active is not None and targeted("status",17,b)["phase"]=="online"
                assert not targeted("unbind",18,a)["configured"]
                assert targeted("status",19,b)["phase"]=="online"
                if args.auto:
                    assert targeted("stop",14,b)["background_disabled"]
                    await peer_b.wait(lambda:peer_b.active is None,"last bot stopped")
                    def app_closed():
                        try: api(base,"/api/health")
                        except OSError: return True
                        return False
                    await peer_b.wait(app_closed,"automatically started App idled after the final stop",45)
                    return {"evidence":"ordinary installed WeCode TUI and two synthetic Bot WebSockets",
                        "host_app_sha256":sha(app),"both_online":True,"tui_exited_before_both_model_tasks":True,
                        "first_stop_preserved_second":True,"first_auth_rejection_preserved_second":True,
                        "first_unbind_preserved_second":True,"automatic_app_ended_after_last_stop":True,
                        "model_http_requests":calls,"real_wecom":False}
                host.terminate();host.wait(15);host=None
                host=await start_host()
                await peer_b.wait(lambda:peer_b.auths==2 and peer_b.active is not None,"desired second bot resumed on cold host")
                assert ws.auths==1 and ws.active is None
                await peer_b.emit("same-id",GROUP,req="cold-redelivery")
                await peer_b.emit("cold-status","/status");assert (await peer_b.result("cold-status"))["stream"]["content"] == "已完成。\nRoom task complete."
                assert "cold-redelivery" not in peer_b.posts and len(model.requests)==calls
                assert targeted("stop",14,b)["background_disabled"]
                await peer_b.wait(lambda:peer_b.active is None,"last bot stopped")
                return {"evidence":"installed host, two supervised synthetic Bot WebSockets and fixed HTTP model",
                    "host_app_sha256":sha(app),"fixture_author_sha256":sha(args.fixture_bin),"same_remote_id_independent_tasks":True,
                    "both_online":True,"local_task_contexts_distinct":True,"first_stop_preserved_second":True,"first_auth_rejection_preserved_second":True,"first_unbind_preserved_second":True,
                    "first_subscriptions":ws.auths,"second_subscriptions":peer_b.auths,
                    "cold_redelivery_extra_model_requests":0,"model_http_requests":calls,"real_wecom":False}
            finally:
                server_b.close();await server_b.wait_closed()
                for writer in tuple(peer_b.clients):writer.close()
        if args.expect_no_png:
            await ws.emit("old-tile",TILE,group=ROOM,image=True)
            r=(await ws.result("old-tile"))["stream"]
            assert r["finish"] and "图片任务入口" in r["content"] and media.fetches==1 and model.requests==[],(r,media.fetches)
            command("stop",3);await ws.wait(lambda:ws.active is None,"old host channel stop")
            return {"evidence":"real installed pre-image host, managed channel; synthetic encrypted HTTPS PNG refused, no inference",
                "host_app_sha256":sha(app),"launcher_sha256":sha(launcher),"installed_author_seal":seal,
                "fixture_author_sha256":sha(args.fixture_bin),"tls_synthetic_original_downloads":media.fetches,"model_http_requests":len(model.requests)}
        await ws.emit("denied","never submit",sender="unauthorized")
        await ws.emit("bad-room","never submit",group="unapproved.room")
        await ws.emit("one",CALC);r=await ws.result("one");assert r["stream"]["finish"] and r["stream"]["content"]=="Stock: 13/3",r
        assert json.loads((work/"inventory-result.json").read_bytes())=={"stock":13,"records":3}
        await ws.emit("one",CALC,req="duplicate-1");await ws.emit("one","modified",req="conflict-1")
        await ws.emit("status1","/status");t=(await ws.result("status1"))["stream"]["content"]
        assert t == "已完成。\nStock: 13/3", t
        direct, = (s for s in command("status",701)["sessions"] if s["name"]=="私聊")
        tid=direct["runId"]
        read=api(base,"/a2a/rpc",{"id":1,"jsonrpc":"2.0","method":"GetTask","params":{"id":tid}})["result"]
        assert read["id"]==tid and read["status"]["state"]=="TASK_STATE_COMPLETED" and len(model.requests)==2
        await ws.emit("file","/file");file=await ws.result("file");assert file=={"msgtype":"file","file":{"media_id":"owned1"}} and ws.chunks==b"Stock: 13/3"
        await ws.emit("two",FOLLOW);assert "earlier" in (await ws.result("two"))["stream"]["content"]
        await ws.emit("group",GROUP,group=ROOM);assert (await ws.result("group"))["stream"]["content"]=="Room task complete."
        if media:
            await ws.emit("unsupported","",group=ROOM,file=True)
            refusal=(await ws.result("unsupported"))["stream"];assert refusal["finish"] and "未下载或提交" in refusal["content"]
            await ws.emit("unsupported","",req="duplicate-refusal",group=ROOM,file=True)
            await ws.emit("unsupported","changed to task",req="refusal-to-task",group=ROOM)
            await ws.emit("bad-tile",TILE,group="unapproved.room",image=True)
            await ws.emit("bad-sender-tile",TILE,group=ROOM,sender="unapproved.member",image=True)
            await ws.emit("tile",TILE,group=ROOM,image=True)
            tile=(await ws.result("tile"))["stream"];assert tile["finish"] and tile["content"]=="Tile: 2x1 red-blue.",tile
            assert media.fetches==1 and len(model.images)==1
            await ws.emit("tile-status","/status",group=ROOM);tile_status=(await ws.result("tile-status"))["stream"]["content"]
            assert tile_status == "已完成。\nTile: 2x1 red-blue.", tile_status
            room, = (s for s in command("status",702)["sessions"] if s["name"]=="已授权群聊")
            image_tid=room["runId"]
            def read_image():
                return api(base,"/a2a/rpc",{"id":3,"jsonrpc":"2.0","method":"GetTask","params":{"id":image_tid,"historyLength":2}})["result"]
            image_task=read_image()
            assert image_task["id"]==image_tid and image_task["contextId"]!=read["contextId"]
            assert any(p.get("data",{}).get("inputReceipt",{}).get("sha256")==TILE_SHA for m in image_task["history"] for p in m["parts"]),image_task
            await ws.emit("tile","changed caption",req="conflicting-tile",group=ROOM,image=True)
        await ws.emit("wait",WAIT);await ws.wait(model.entered.is_set,"working model request")
        await ws.emit("cancel","/stop");cancel=(await ws.result("cancel"))["stream"]["content"];assert "已停止" in cancel,cancel
        model.release.set();original=await ws.result("wait");assert "停止" in original["stream"]["content"]
        assert all(v.get("stream",{}).get("content")!="late result" for arr in ws.posts.values() for v in arr)
        assert command("stop",3)["background_disabled"];await ws.wait(lambda:ws.active is None,"managed Stop closed original connection")
        calls=len(model.requests);baseline_effects=(work/"effects.jsonl").read_text().splitlines();assert len(baseline_effects)==1
        assert not any(ident in ws.posts for ident in ("req-denied","req-bad-room","duplicate-1","conflict-1"));assert calls==5+bool(media),model.requests
        assert all(names==["inventory_count"] for _,names in model.requests),model.requests
        host.terminate();host.wait(15);host=None
        host=await start_host()
        cold=api(base,"/a2a/rpc",{"id":2,"jsonrpc":"2.0","method":"GetTask","params":{"id":tid}})["result"]
        assert cold==read and len(model.requests)==calls
        assert command("start",4)["start_requested"];await ws.wait(lambda:ws.auths==2,"cold channel re-enabled")
        await ws.emit("one",CALC,req="duplicate-cold");await ws.emit("status-cold","/status");rc=await ws.result("status-cold")
        assert "已停止" in rc["stream"]["content"]
        assert "duplicate-cold" not in ws.posts and len(model.requests)==calls and (work/"effects.jsonl").read_text().splitlines()==baseline_effects
        if media:
            assert read_image()==image_task
            await ws.emit("tile",TILE,req="duplicate-cold-tile",group=ROOM,image=True)
            await ws.emit("image-barrier","/status",group=ROOM);await ws.result("image-barrier")
            assert media.fetches==3 and len(model.images)==1 and len(model.requests)==calls
            assert not any(x in ws.posts for x in ["req-bad-tile","req-bad-sender-tile","conflicting-tile","duplicate-cold-tile","duplicate-refusal","refusal-to-task"])
        command("stop",5);await ws.wait(lambda:ws.active is None,"final stop");assert ws.notices==[]
        return {"evidence":"installed scoped bot, synthetic WeCom and fixed HTTP model","host_app_sha256":sha(app),"launcher_sha256":sha(launcher),
            "fixture_author_sha256":sha(args.fixture_bin),"installed_author_seal":seal,"model_http_requests":calls,"model_tool_lists":[names for _,names in model.requests],
            "verified_artifact":{"stock":13,"records":3},"physical_tool_writes":len(baseline_effects),"acked_file_bytes":len(ws.chunks),
            "websocket_subscriptions":ws.auths,"denied_remote_tasks":0,"private_group_contexts_separate":True,"public_task_get_cold_equal":cold==read,
            "late_response_delivered":False,"cold_redelivery_extra_requests":0,"real_wecom":False,"real_model":False,
            **({"terminal_refusal_wire_count":len(ws.posts["req-unsupported"]),"terminal_refusal_redelivery_extra_model":0,"tls_synthetic_original_downloads":media.fetches,"fixed_model_image_receipts":model.images,"cold_image_exact_receipt":True} if media else {})}
    finally:
        model.release.set()
        if host and host.poll() is None:
            if args.auto:
                try: host.stdin.write(b"q");host.stdin.flush()
                except OSError: pass
            else: host.terminate()
            try: host.wait(12)
            except subprocess.TimeoutExpired:host.kill();host.wait(5)
        if log:log.close()
        server.close();await server.wait_closed()
        for w in tuple(ws.clients):w.close()
        model.shutdown();model.server_close()
        if media:media.shutdown();media.server_close()

def main():
    if sys.argv[1:2]==["--tool"]:author_tool(pathlib.Path(sys.argv[2]));return
    if sys.argv[1:2]==["--tty"]:setup_tty(*sys.argv[2:]);return
    if sys.argv[1:2]==["--tui"]:tui_fixture(*sys.argv[2:]);return
    cli=argparse.ArgumentParser(description=__doc__);cli.add_argument("--fixture-bin",type=pathlib.Path,required=True);cli.add_argument("--launcher",default="wecode");cli.add_argument("--evidence",type=pathlib.Path);mode=cli.add_mutually_exclusive_group()
    mode.add_argument("--auto",action="store_true",help="dual bot native TUI closure and automatic App lifetime")
    mode.add_argument("--dual",action="store_true",help="installed two-bot simultaneous lifecycle")
    mode.add_argument("--with-png",action="store_true",help="exercise scoped input through the real local HTTPS fixture")
    mode.add_argument("--expect-no-png",action="store_true",help="exercise refusal in an installed tool-scoped host predating PNG")
    mode.add_argument("--feedback",action="store_true",help="verify prompt working and final on one passive reply")
    mode.add_argument("--no-model",action="store_true",help="exercise a clear, nonblocking refusal on an installed host without a model")
    a=cli.parse_args()
    a.fixture_bin=a.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-bot-installed-") as d:
        result=asyncio.run(asyncio.wait_for(exercise(pathlib.Path(d).resolve(),a),110))
    if a.evidence:
        with a.evidence.open("x") as f:f.write(json.dumps(result,ensure_ascii=False,indent=2)+"\n")
    print(dumped(result))
if __name__=="__main__": main()
