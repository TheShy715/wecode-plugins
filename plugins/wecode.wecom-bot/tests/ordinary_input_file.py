"""Run with ordinary_media.py --files against an installed host + private fixture package.

The fixed HTTP peer is a transport probe, not evidence of model intelligence.
It answers only after reconstructing the actual original from separate tool pages.
"""
import base64
import hashlib
import http.server
import json
import secrets
import subprocess
import threading

from installed import BOT, MEDIA, TEST_KEY, dumped
from native_panel import label, open_plugins


LOCAL = "只在本机复查附件 PRIVATE-LOCAL-FILE-TURN"
REMOTE = "请从企微再次复查上一份文本附件"


def encrypt(original):
    """Official 32-byte padding; all keys and contents in this test are synthetic."""
    key = base64.b64decode(TEST_KEY, validate=True)
    n = 32 - len(original) % 32
    return subprocess.run(["openssl", "enc", "-aes-256-cbc", "-nopad",
                           "-K", key.hex(), "-iv", key[:16].hex()],
                          input=original + bytes([n]) * n, capture_output=True,
                          check=True, timeout=5).stdout


class FileModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        msgs = req["messages"]
        last = max(i for i,m in enumerate(msgs) if m["role"] == "user")
        question = msgs[last]["content"]
        turn = ("local" if LOCAL == question else "mixed" if REMOTE == question else "initial")
        assert turn != "initial" or "文本附件" in question
        encoded = dumped(req)
        assert MEDIA not in encoded and TEST_KEY not in encoded
        if turn == "mixed":
            assert LOCAL not in encoded
            assert not ({"read_previous_task","search_previous_tasks","read_context_message"} & {t["function"]["name"] for t in req["tools"]})
        assert "read_input_file" in {t["function"]["name"] for t in req["tools"]}
        pages = []
        for m in msgs[last+1:]:
            if m["role"] == "tool":
                page = json.loads(m["content"])
                page = page.get("value",page)
                assert page["status"]=="ok",page
                pages.append(page)
        self.server.requests.append(turn)
        if not pages or pages[-1]["next_offset"] is not None:
            args = (dict(offset=0,max_bytes=7) if not pages else
                    dict(offset=pages[-1]["next_offset"], max_bytes=4096, sha256=pages[-1]["sha256"]))
            if not pages and turn == "initial":
                assert self.server.secret not in encoded
            message = {"role":"assistant","tool_calls":[{"id":f"{turn}-read-{len(pages)}",
                "type":"function","function":{"name":"read_input_file","arguments":dumped(args)}}]}
            finish="tool_calls"
        else:
            raw = b"".join(p["text"].encode("utf8") for p in pages)
            h = hashlib.sha256(raw).hexdigest()
            assert len(raw)==pages[-1]["total_bytes"] and all(p["sha256"]==h for p in pages)
            self.server.receipts[turn] = raw
            message = {"role":"assistant","content":f"{turn} verified {h[:16]}"}
            finish="stop"
        b=dumped({"id":"synthetic-file","choices":[{"index":0,"finish_reason":finish,"message":message}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.send_header("Content-Length",str(len(b)))
        self.end_headers()
        self.wfile.write(b)


async def exercise(tui, peer, media, model, setting, manage):
    model.requests = []
    model.receipts = {}
    model.secret = secrets.token_hex(12)
    original = ("  文件\r\n\t🍀e\u0301:"+model.secret+"  \r\n").encode("utf8")
    digest = hashlib.sha256(original).hexdigest()
    media.ciphertext = encrypt(original)
    await setting(MEDIA)
    await peer.emit("wrong","",file=True,sender="unbound-user")
    await peer.emit("images-only","",file=True)
    assert "未下载或提交" in (await peer.result("images-only"))["stream"]["content"]
    assert not model.requests and media.fetches==0 and "req-wrong" not in peer.posts
    await setting(MEDIA,6)
    # A filename's extension is not a reason to open a path or change the bytes.
    await peer.emit("attachment","",file=True)
    assert (await peer.result("attachment"))["stream"]["content"]==f"initial verified {digest[:16]}"
    assert model.receipts["initial"]==original and media.fetches==1
    session, = manage("status")["sessions"]
    assert session["mode"]=="tools"
    await tui.select(label(BOT,legacy=True),key="Tab")
    await tui.select("私聊")
    await tui.wait(f"initial verified {digest[:16]}")
    frames = {k:len(v) for k,v in peer.posts.items()}
    tui.text(LOCAL)
    await tui.wait(f"local verified {digest[:16]}")
    assert model.receipts["local"]==original and frames=={k:len(v) for k,v in peer.posts.items()}
    await peer.emit("mixed", REMOTE)
    assert (await peer.result("mixed"))["stream"]["content"]==f"mixed verified {digest[:16]}"
    assert model.receipts["mixed"]==original
    await peer.emit("attachment","",file=True,req="dup-file")
    await peer.wait(lambda:media.fetches==2,"verified original redelivery")
    await peer.emit("barrier","/status")
    await peer.result("barrier")
    assert model.requests==[k for k in ("initial","local","mixed") for _ in range(3)]
    assert "dup-file" not in peer.posts and peer.auths==1
    media.ciphertext = encrypt(b"changed same delivery")
    await peer.emit("attachment","",file=True,req="changed-dup")
    await peer.wait(lambda:media.fetches==3,"changed duplicate checked")
    await peer.emit("barrier2","/status")
    await peer.result("barrier2")
    assert "changed-dup" not in peer.posts and len(model.requests)==9
    media.ciphertext=encrypt(b"not-a-UTF8-text-file\x00\xff")
    await peer.emit("binary","",file=True)
    assert "未读取" in (await peer.result("binary"))["stream"]["content"]
    assert media.fetches==4 and len(model.requests)==9
    await open_plugins(tui)
    # While the actual TLS downloader is waiting, revoke the grant via the
    # already-open native setting. Bytes in flight must not reach the host.
    media.ciphertext = encrypt(original)
    media.hold_response = threading.Event()
    async def started_transfer():
        await peer.emit("revoked-in-flight", "", file=True)
        await peer.wait(lambda: media.fetches == 5, "author first admitted the origin")
    try:
        await setting("-", 6, before_apply=started_transfer)
    finally:
        media.hold_response.set()
    assert "没有提交" in (await peer.result("revoked-in-flight"))["stream"]["content"]
    assert len(model.requests) == 9
    await peer.emit("revoked","",file=True)
    assert "未下载或提交" in (await peer.result("revoked"))["stream"]["content"]
    assert media.fetches==5 and len(model.requests)==9
    return dict(original_bytes=len(original),original_sha256=digest,external_original_exact=True,
                native_tui_original_exact=True,external_after_private_turn_exact=True,
                private_input_disclosed=False,unchanged_duplicate_dispatches=0,
                old_image_grant_file_fetches=0,wrong_sender_fetches=0,
                changed_duplicate_dispatches=0,binary_dispatches=0,
                revoked_file_fetches=0,revocation_during_download_dispatches=0,
                verified_fetches=media.fetches,
                fixed_model_requests=len(model.requests),real_wecom=False,real_model=False)
