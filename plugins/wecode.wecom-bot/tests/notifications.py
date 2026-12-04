"""Check long-task notification routing in the fixture-feature plugin executable.
Ordinary socket and A2A traffic, synthetic peers only, no WeCom account/model.
Run: python3 -B tests/notifications.py PATH/TO/fixture/wecode-wecom-bot
"""
import argparse
import asyncio
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile
import threading

from installed import BOT, DUMMY, EXT, MEMBER, ROOM, Synthetic


class Host(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Rpc)
        self.ctx = None
        self.state = "WORKING"
        self.sends = self.gets = self.cancels = 0
        self.port = self.server_port

    def task(self):
        return {
            "id": "opaque-task-73", "contextId": self.ctx,
            "status": {"state": "TASK_STATE_" + self.state},
            "artifacts": ([{"parts": [{"mediaType": "text/plain", "text": "archive-73: 归档完成 🪶"}]}]
                          if self.state == "COMPLETED" else []),
        }


class Rpc(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_): pass

    def out(self, obj):
        body = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if self.headers.get("A2A-Extensions") == EXT:
            self.send_header("A2A-Extensions", EXT)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.path == "/.well-known/agent-card.json"
        self.out({"supportedInterfaces": [{"protocolBinding": "JSONRPC", "protocolVersion": "1.0",
                                          "url": f"http://127.0.0.1:{self.server.port}/a2a/rpc"}],
                  "capabilities": {"extensions": [{"uri": EXT}]}})

    def do_POST(self):
        assert self.path == "/a2a/rpc"
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        params, host = req["params"], self.server
        if req["method"] == "SendMessage":
            host.sends += 1
            assert params["metadata"][EXT]["allowedTools"] == []
            host.ctx = params["message"]["contextId"]
            result = {"task": host.task()}
        else:
            assert params["id"] == "opaque-task-73"
            if req["method"] == "CancelTask":
                host.cancels += 1
                host.state = "CANCELED"
            else:
                assert req["method"] == "GetTask"
                host.gets += 1
            result = host.task()
        self.out({"jsonrpc": "2.0", "id": req["id"], "result": result})


class WeCom(Synthetic):
    def __init__(self, lose_ack):
        super().__init__()
        self.lose_ack = lose_ack

    async def send(self, writer, obj, opcode=1):
        if (self.lose_ack and isinstance(obj, dict) and "errcode" in obj and
                obj.get("headers", {}).get("req_id", "").startswith("aibot_send_msg-")):
            return  # the peer applied the send; only its ACK is lost
        await super().send(writer, obj, opcode)


async def scenario(executable, parent, mode):
    state = parent / mode
    state.mkdir(mode=0o700)
    host = Host()
    thread = threading.Thread(target=host.serve_forever, daemon=True)
    thread.start()
    peer = WeCom(mode == "lost_ack")
    server = await asyncio.start_server(peer.conn, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    settings = state / "settings.json"
    settings.write_text(json.dumps({"version": 1, "bot_id": BOT, "secret": DUMMY, "private_user": MEMBER,
                                     "allowed_group": ROOM, "allowed_tools": [], "host_port": host.port,
                                     "notify_completion": mode != "off"}))
    settings.chmod(0o600)
    proc = await asyncio.create_subprocess_exec(
        executable, "serve-fixture", "--state", str(state), "--peer", f"127.0.0.1:{port}",
        env={**os.environ, "HOME": str(parent)}, stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.PIPE,
    )

    def receipt_status():
        with sqlite3.connect(f"file:{state / 'events.sqlite'}?mode=ro", uri=True) as db:
            return [s for (s,) in db.execute("SELECT status FROM bot_delivery WHERE phase='final' ORDER BY rowid")]

    try:
        await peer.wait(lambda: peer.auths == 1 or proc.returncode is not None, "fixture auth", 5)
        assert proc.returncode is None, "expected a fixture-feature binary"
        group = ROOM if mode == "confirmed" else None
        await peer.emit("origin", "long synthetic task", group=group)
        progress = await peer.result("origin")
        assert progress["stream"]["finish"] and "已受理" in progress["stream"]["content"], (mode, progress, host.sends, host.gets)
        if mode == "stopped":
            await peer.emit("stop", "/stop", group=group)
            await peer.result("stop")
            assert host.cancels == 1
            # A subsequently inconsistent or late success is not a completion notification.
            host.state = "COMPLETED"
        else:
            host.state = "COMPLETED"
        if mode in {"confirmed", "lost_ack"}:
            await peer.wait(lambda: len(peer.notices) == 1, "proactive completion", 8)
            post = peer.notices[0]
            assert post["chatid"] == (ROOM if group else MEMBER)
            assert "archive-73: 归档完成 🪶" in post["markdown"]["content"]
            if mode == "lost_ack":
                await peer.wait(lambda: peer.auths == 2, "fresh generation after lost ACK", 9)
            await peer.emit("origin", "long synthetic task", req="fresh-redelivery", group=group)
            await peer.wait(lambda: receipt_status() == ["unknown" if mode == "lost_ack" else "confirmed"],
                            "durable single final intent")
            await asyncio.sleep(.5)
            assert "fresh-redelivery" not in peer.posts
        else:
            await asyncio.sleep(3.0)  # beyond the first observation in the positive control
            assert not peer.notices
        assert host.sends == 1 and not peer.error
        return {"mode": mode, "original_tasks": host.sends, "proactive_messages": len(peer.notices),
                "cancel_calls": host.cancels, "socket_generations": peer.auths, "final_receipts": receipt_status()}
    finally:
        if proc.returncode is None:
            proc.terminate()
        await proc.wait()
        server.close()
        await server.wait_closed()
        await asyncio.to_thread(host.shutdown)
        host.server_close()
        thread.join(timeout=1)


async def main(executable):
    with tempfile.TemporaryDirectory(prefix="wecode-bot-notification-") as temp:
        base = Path(temp).resolve()
        binary = base / "fixture-plugin"
        shutil.copy2(executable, binary)
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        results = await asyncio.gather(*(scenario(binary, base, mode) for mode in
                                         ("confirmed", "off", "stopped", "lost_ack")))
        return {"fixture_plugin_sha256": digest, "scope": "synthetic local A2A/WeCom, no model", "cases": results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--result", type=Path)
    args = parser.parse_args()
    out = json.dumps(asyncio.run(main(args.executable)), ensure_ascii=False, indent=2) + "\n"
    if args.result:
        args.result.write_text(out)
    print(out, end="")
