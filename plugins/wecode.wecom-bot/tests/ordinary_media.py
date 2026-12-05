"""Installed owner conversation: verified PNG, real host progress, final text export.

Only local fixed model + synthetic WeCom/TLS media peers. Reuses the installed
TUI workspace-binding journey, never grants access to a real project or tenant.
"""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading

from installed import confirm_seeded_connections, management_input
from installed import (BOT, DUMMY, MEMBER, MEDIA, PKG, TILE, TILE_SHA, Synthetic,
                       api, binary_setup, dumped, serve_tls, sha, tile_receipt, write)
from native_panel import Tui, label, open_plugins
from owner_workspace_ui import accepted, choose, close_private_windows


class PictureModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        message = next(m for m in reversed(request["messages"]) if m["role"] == "user")
        tile = tile_receipt(message["content"], request)
        assert any(t["function"]["name"] == "read" for t in request["tools"])
        self.server.images.append(tile)
        assert self.server.release.wait(16), "model held without a visible, factual stage"
        text = f'{tile["width"]}×{tile["height"]} PNG: {tile["rgb"]}'
        body = dumped({"id":"local-image","choices":[{"index":0,"finish_reason":"stop",
            "message":{"role":"assistant","content":text}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


async def run(root, opts):
    project = root / "owner-pictures"
    project.mkdir()
    home = root / "home"
    home.mkdir()
    env = {k:v for k,v in os.environ.items() if k in {"PATH","LANG","TMPDIR","LC_ALL"}}
    env.update(HOME=str(home), TERM="xterm-256color", PYTHONDONTWRITEBYTECODE="1")
    kit = json.loads(subprocess.check_output([opts.launcher,"plugin-kit"], env=env))
    launcher = Path(kit["app"]).parent / "wecode"
    from ordinary_input_file import FileModel
    from ordinary_png_file import Model as EnvelopeModel
    old=getattr(opts,"previous_png_package",None)
    two=getattr(opts,"two_png_bots",False)
    model = http.server.ThreadingHTTPServer(("127.0.0.1",0), EnvelopeModel if (old or two) else FileModel if opts.files else PictureModel)
    model.release = threading.Event()
    model.images = []
    threading.Thread(target=model.serve_forever,daemon=True).start()
    media = serve_tls(root)
    peer = Synthetic()
    wire = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    tui = None
    started = False
    cleanup=[]
    try:
        port = wire.sockets[0].getsockname()[1]
        app,profile,host_project,seal,base = binary_setup(root,opts.fixture_bin,launcher,model,port,env,seed=False)
        rebind=getattr(opts,"rebind_png",False)
        if rebind or two: project=host_project
        tui = Tui(root,launcher,profile,env,cwd=project)
        await tui.wait("Ctrl+J")
        await open_plugins(tui)
        await tui.wait("添加机器人")
        data = root/"packages"/".wecode-managed-v1"/"data-v1"
        state, = (p for p in data.iterdir() if p.is_dir())
        pair=None
        if rebind or two:
            from ordinary_media_pair import enroll
            async def pair(owner=peer,peer_port=port):
                return await enroll(root,base,opts.wecode_web.resolve(),owner,peer_port,media,state)
            first=await pair()
            if two: cleanup.append(first.name)
            await tui.wait("机器人 1")
        else:
            settings = state/"settings.json"
            write(settings, dict(version=1,bot_id=BOT,secret=DUMMY,private_user=MEMBER,
                 notify_completion=True,fixture_peer=f"127.0.0.1:{port}",
                 fixture_media_peer=f"127.0.0.1:{media.server_port}",fixture_media_ca=(root/"root.pem").read_text()))
            settings.chmod(0o600)
            await tui.wait(label(BOT, legacy=True))
            await choose(tui,project)
        assert accepted(root)[0][1] == str(project.resolve())
        api(base,"/api/tasks",{"instance":"local","task":"bot-management"})
        confirm_seeded_connections(base, "bot-management")
        seq = 0
        def manage(op,bot=None):
            nonlocal seq
            seq += 1
            r = api(base,"/api/tasks/local/bot-management/commands",
                {"id":f"media-{seq}","name":PKG+"::wecom-bot."+op,"input":management_input(manage,op,bot)})
            assert r["status"]=="succeeded", r
            return r["value"]
        started = True
        assert manage("start")["start_requested"]
        await peer.wait(lambda:peer.active is not None,"supervised owner connection")
        async def media_setting(value, mode=5, before_apply=None,target_label=None):
            await tui.select("添加机器人")
            await tui.wait("5  已配对机器人：管理图片来源" if mode==5 else ("6  已配对机器人：管理文件来源","6  已配对机器人：管理文本文件来源"))
            tui.text(str(mode))
            if target_label:
                import re
                listing=await tui.wait('序号（回车取消）')
                matches=re.findall(r'^\s*(\d+)\s+'+re.escape(target_label)+r'\s*$',listing,re.MULTILINE)
                assert len(matches)==1,listing
                tui.text(matches[0])
            await tui.wait("输入新的来源")
            if before_apply is not None:
                await before_apply()
            tui.text(value)
            await tui.wait("已结束本机设置")
        if two:
            from ordinary_file_two_bots import exercise
            facts=await exercise(peer,media,model,media_setting,manage,pair,cleanup)
            return dict(host_app_sha256=sha(app),installed_fixture_package=seal,**facts)
        if old:
            from ordinary_png_file import exercise
            facts=await exercise(tui,peer,media,model,media_setting,manage,old,app,launcher,profile,root,env,pair=pair)
            return dict(host_app_sha256=sha(app),installed_fixture_package=seal,**facts)
        if opts.files:
            from ordinary_input_file import exercise
            facts=await exercise(tui,peer,media,model,media_setting,manage)
            return dict(host_app_sha256=sha(app),installed_fixture_package=seal,**facts)
        await peer.emit("unapproved",TILE,image=True)
        assert "图片未下载" in (await peer.result("unapproved"))["stream"]["content"]
        assert media.fetches==0 and not model.images
        # No direct allowlist writes. Exercise the actual private setup and active
        # background connection under the normal /plugins panel.
        await media_setting(MEDIA)
        assert peer.auths == 1 and manage("status")["phase"]=="online"
        await peer.emit("denied",TILE,sender="not-the-owner",image=True)
        await peer.emit("unsupported","",file=True)
        refusal=(await peer.result("unsupported"))["stream"]["content"]
        assert "未下载或提交" in refusal and media.fetches==0 and not model.images,refusal
        await peer.emit("tile",TILE,image=True)
        await peer.wait(lambda:bool(model.images),"ordinary model got checked image")
        await peer.wait(lambda:len(peer.posts.get("req-tile",[]))>=2,"actual model phase",8)
        before=[frame["stream"] for frame in peer.posts["req-tile"]]
        assert [frame["content"] for frame in before] == ["WeCode 正在处理…","WeCode 正在等待模型回复…"], before
        assert all(not frame["finish"] for frame in before) and len({frame["id"] for frame in before})==1
        model.release.set()
        answer=(await peer.result("tile"))["stream"]
        assert answer == dict(id=before[0]["id"],content="2×1 PNG: ff00000000ff",finish=True),answer
        session, = manage("status")["sessions"]
        assert session["mode"]=="tools"
        await peer.emit("export","/file")
        file=await peer.result("export")
        assert file == {"msgtype":"file","file":{"media_id":"owned1"}} and peer.chunks==answer["content"].encode()
        await peer.emit("tile",TILE,image=True,req="redelivery")
        await peer.emit("barrier","/status")
        status=(await peer.result("barrier"))["stream"]["content"]
        assert status=="已完成。\n"+answer["content"] and session["runId"] not in status
        await peer.wait(lambda:media.fetches==2,"original checked on redelivery")
        assert "redelivery" not in peer.posts and "req-denied" not in peer.posts
        assert model.images==[dict(sha256=TILE_SHA,width=2,height=1,rgb="ff00000000ff")]
        await media_setting("-")
        await peer.emit("revoked",TILE,image=True)
        assert "图片未下载" in (await peer.result("revoked"))["stream"]["content"]
        assert media.fetches==2 and len(model.images)==1 and peer.auths==1
        await tui.select(label(BOT, legacy=True), key="Tab")
        await tui.select("私聊")
        await tui.wait(answer["content"])
        return dict(host_app_sha256=sha(app),installed_fixture_package=seal,ordinary_tools=True,
            approved_original_sha256=TILE_SHA,model_requests=1,image_dimensions=[2,1],
            observed_progress=["working","model","completed"],same_message=True,original_tui=True,
            file_export_bytes=len(peer.chunks),file_export_sha256=hashlib.sha256(peer.chunks).hexdigest(),
            wrong_sender_replies=0,unsupported_file_downloads=0,live_origin_approval_via_panel=True,
            live_origin_revocation_no_fetch=True,subscriptions=peer.auths,extra_model_requests_on_replay=0,
            real_wecom=False,real_model=False)
    finally:
        model.release.set()
        if started:
            try:
                if cleanup:
                    for key in cleanup: manage("stop",key)
                else: manage("stop")
            except (OSError,KeyError,AssertionError):
                pass
        if tui:
            await close_private_windows([tui],base)
        wire.close()
        await wire.wait_closed()
        for server in (model,media):
            server.shutdown()
            server.server_close()


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher",default="wecode")
    parser.add_argument("--fixture-bin",type=Path,required=True)
    parser.add_argument("--files",action="store_true",help="Verify the independent UTF-8 attachment profile instead of re-running the PNG journey")
    parser.add_argument("--previous-png-package",type=Path, help="Mounted real 0.1.11 fixture package for the PNG-file upgrade/rollback journey")
    parser.add_argument("--rebind-png",action="store_true",help="Verify fresh and old same-owner pairing in a real installed private Web UI")
    parser.add_argument("--wecode-web",type=Path,help="WeCode source web/ with installed Playwright devDependencies")
    parser.add_argument("--two-png-bots",action="store_true",help="Verify two simultaneous independent same-workspace owners using installed private Web setup")
    args=parser.parse_args()
    if args.two_png_bots and (not args.wecode_web or not args.wecode_web.is_dir() or args.previous_png_package):
        parser.error("--two-png-bots requires --wecode-web; test it independently from the rollback case")
    if args.rebind_png and not (args.previous_png_package and args.wecode_web and args.wecode_web.is_dir()):
        parser.error("--rebind-png requires --previous-png-package and --wecode-web")
    args.fixture_bin=args.fixture_bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wecode-ordinary-media-") as tmp:
        result=asyncio.run(asyncio.wait_for(run(Path(tmp).resolve(),args),190 if args.rebind_png or args.two_png_bots else 120))
    print(json.dumps(result,ensure_ascii=False))
