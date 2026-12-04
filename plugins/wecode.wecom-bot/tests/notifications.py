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
        self.complete_on_cancel = False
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
                host.state = "COMPLETED" if host.complete_on_cancel else "CANCELED"
            else:
                assert req["method"] == "GetTask"
                host.gets += 1
            result = host.task()
        self.out({"jsonrpc": "2.0", "id": req["id"], "result": result})


class WeCom(Synthetic):
    def __init__(self, mode):
        super().__init__()
        self.mode = mode
        self.open_ack_seen = False
        self.release_ack = asyncio.Event()

    async def send(self, writer, obj, opcode=1):
        if isinstance(obj, dict) and "errcode" in obj:
            req = obj["headers"]["req_id"]
            if self.mode == "lost_ack" and req.startswith("aibot_send_msg-"):
                return  # the peer applied the proactive send; only its ACK is lost
            if req == "req-origin" and not self.open_ack_seen:
                self.open_ack_seen = True
                if self.mode == "open_rejected":
                    obj = {**obj, "errcode": 45009}
                elif self.mode == "open_lost":
                    return
                elif self.mode == "open_delayed":
                    await asyncio.wait_for(self.release_ack.wait(), 4)
        await super().send(writer, obj, opcode)


async def scenario(executable, parent, mode):
    state = parent / mode
    state.mkdir(mode=0o700)
    host = Host()
    thread = threading.Thread(target=host.serve_forever, daemon=True)
    thread.start()
    peer = WeCom(mode)
    host.complete_on_cancel = mode == "stop_race"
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

    def receipt_status(phase="final"):
        with sqlite3.connect(f"file:{state / 'events.sqlite'}?mode=ro", uri=True) as db:
            return [s for (s,) in db.execute("SELECT status FROM bot_delivery WHERE phase=? ORDER BY rowid", (phase,))]

    try:
        await peer.wait(lambda: peer.auths == 1 or proc.returncode is not None, "fixture auth", 5)
        assert proc.returncode is None, "expected a fixture-feature binary"
        group = ROOM if mode == "confirmed" else None
        if mode == "fast":
            host.state = "COMPLETED"
        await peer.emit("origin", "long synthetic task", group=group)
        if mode in {"fast", "redelivery_before_wire"}:
            key = "origin"
            if mode == "redelivery_before_wire":
                await peer.wait(lambda: host.sends == 1, "host admission", 3)
                peer.active.close()
                await peer.wait(lambda: peer.auths == 2, "reconnect before first send intent", 12)
                assert not peer.posts and not receipt_status("stream_open") and not receipt_status()
                host.state = "COMPLETED"
                key = "recover"
                await peer.emit("origin", "long synthetic task", req="req-" + key)
            final = await peer.result(key)
            assert "archive-73" in final["stream"]["content"]
            assert [p["stream"]["finish"] for p in peer.posts["req-" + key]] == [True]
            assert not receipt_status("stream_open") and host.sends == 1 and not peer.error
            return {"mode": mode, "original_tasks": host.sends, "wire_finish_flags": [True],
                    "socket_generations": peer.auths}
        await peer.wait(lambda: peer.posts.get("req-origin"), "working indicator", 3)
        opened,=peer.posts["req-origin"]
        assert opened["stream"]["finish"] is False and "正在处理" in opened["stream"]["content"]
        if mode.startswith("open_") or mode == "stop_race":
            assert host.sends == 1, "host admission must precede the wire receipt"
            if mode == "stop_race":
                await peer.emit("stop", "/stop")
                stop = await peer.result("stop")
                assert host.cancels == 1 and "已结束" in stop["stream"]["content"]
                assert "archive-73" not in stop["stream"]["content"]
            else:
                host.state = "COMPLETED"
            if mode == "open_lost":
                await peer.wait(lambda: peer.auths == 2, "retire generation after missing open ACK", 12)
                await peer.emit("origin", "long synthetic task", req="redelivery")
                await peer.emit("status", "/status")
                status = await peer.result("status")
                assert "archive-73" in status["stream"]["content"]
                await asyncio.sleep(.3)
                assert len(peer.posts["req-origin"]) == 1 and "redelivery" not in peer.posts
                assert receipt_status("stream_open") == ["unknown"] and not receipt_status()
            else:
                if mode == "open_delayed":
                    await asyncio.sleep(.5)
                    assert len(peer.posts["req-origin"]) == 1, "do not overlap writes on one req_id"
                    peer.release_ack.set()
                final = await peer.result("origin")
                assert [p["stream"]["finish"] for p in peer.posts["req-origin"]] == [False, True]
                assert final["stream"]["id"] == opened["stream"]["id"]
                if mode == "stop_race":
                    assert "停止" in final["stream"]["content"] and "archive-73" not in final["stream"]["content"]
                    await peer.wait(lambda: receipt_status("stop_close") == ["confirmed"], "suppressed result closed")
                    assert not receipt_status()
                else:
                    assert "archive-73" in final["stream"]["content"]
                    await peer.wait(lambda: receipt_status() == ["confirmed"], "unaffected final intent")
                assert receipt_status("stream_open") == ["rejected" if mode == "open_rejected" else "confirmed"]
            assert host.sends == 1 and not peer.notices and not peer.error
            return {"mode": mode, "original_tasks": host.sends, "frames_on_original": len(peer.posts["req-origin"]),
                    "cancel_calls": host.cancels, "socket_generations": peer.auths, "open_receipts": receipt_status("stream_open"),
                    "stop_close_receipts": receipt_status("stop_close"), "final_receipts": receipt_status()}
        progress = await peer.result("origin",140)
        assert progress["stream"]["finish"] and "仍在" in progress["stream"]["content"]
        assert opened["stream"]["id"] == progress["stream"]["id"]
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
                                         ("confirmed", "off", "stopped", "lost_ack", "open_rejected",
                                          "open_delayed", "open_lost", "stop_race", "fast",
                                          "redelivery_before_wire")))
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
