#!/usr/bin/env python3
"""Native W-255 late file results: real installed host and author; only local peers.

Reuses ordinary_media's isolated managed installation, actual TUI grant and
synthetic HTTPS/WebSocket. Each case keeps the real 120-second passive budget.
"""
import argparse
import asyncio
import hashlib
import http.server
import json
from pathlib import Path
import sqlite3
import tempfile
import time

import ordinary_input_file as file_fixture
import ordinary_media
from ordinary_input_file import encrypt
from installed import BOT, CIPHERTEXT, MEDIA, MEMBER, TEST_KEY, TILE_SHA, dumped, tile_receipt
from notifications import WeCom

OPENING = "Synthetic intermediate assistant before tool result; NOT FOR CHANNEL"
ORIGINAL = "  延时归档\r\n\t🍀e\u0301, final owner bytes  \r\n".encode("utf8")
DIGEST = hashlib.sha256(ORIGINAL).hexdigest()
EVENT = "late-file"

def event_id():
    digest=hashlib.sha256()
    for value in ["event","local",BOT,EVENT]:
        b=value.encode()
        digest.update(len(b).to_bytes(8,"big"))
        digest.update(b)
    return "wb-event-"+digest.hexdigest()

def receipt(root):
    ledgers=list((root/"packages"/".wecode-managed-v1"/"data-v1").glob("**/events.sqlite"))
    assert len(ledgers)==1
    with sqlite3.connect(ledgers[0].as_uri()+"?mode=ro",uri=True) as db:
        row=db.execute("SELECT state,stop FROM bot_inbox WHERE event=?",(event_id(),)).fetchone()
        deliveries=dict(db.execute("SELECT phase,status FROM bot_delivery WHERE event=?",(event_id(),)))
    return dict(state=row[0],stop=bool(row[1]),delivery=deliveries)

class HoldModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            req=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert MEDIA not in dumped(req) and TEST_KEY not in dumped(req)
            messages=req["messages"]
            start=max(i for i,m in enumerate(messages) if m["role"]=="user")
            self.server.requests += 1
            ready=False
            if self.server.png:
                pixels=tile_receipt(messages[start]["content"],req,expected_caption=None)
                assert pixels["sha256"]==TILE_SHA and pixels["rgb"]=="ff00000000ff"
                ready=True
            else:
                assert "文本附件" in messages[start]["content"]
                assert "read_input_file" in {t["function"]["name"] for t in req["tools"]}
                pages=[json.loads(m["content"]) for m in messages[start+1:] if m["role"]=="tool"]
                if pages:
                    page=pages[-1].get("value",pages[-1])
                    assert page["status"]=="ok" and page["next_offset"] is None
                    assert page["text"].encode("utf8")==ORIGINAL and page["sha256"]==DIGEST
                    ready=True
            if ready:
                self.server.file_read=True
                assert self.server.release.wait(153), "the real 120-second window did not close"
                msg={"role":"assistant","content":self.server.final}
            else:
                msg={"role":"assistant","content":OPENING,
                     "tool_calls":[{"id":"read-original","type":"function","function":{
                       "name":"read_input_file","arguments":dumped({"offset":0,"max_bytes":4096})}}]}
            body=dumped({"id":"synthetic-late","choices":[{
                "index":0,"message":msg,"finish_reason":"stop" if ready else "tool_calls",
            }]}).encode()
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.send_header("Content-Length",str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            if ready:
                self.server.finished=True
        except Exception as exc:
            self.server.error=str(exc)
            self.send_error(500)

def exercise_for(case, root):
    async def exercise(tui, peer, media, model, setting, manage):
        model.requests=0
        model.file_read=model.finished=False
        model.error=None
        model.png=case=="png"
        sha=TILE_SHA if model.png else DIGEST
        model.final="已核对附件原件："+sha[:24]
        media.ciphertext=CIPHERTEXT if model.png else encrypt(ORIGINAL)
        await setting(MEDIA,6)
        started=time.monotonic()
        await peer.emit(EVENT,"",file=True)
        await peer.wait(lambda:model.file_read or model.error,"actual host read the original")
        assert model.file_read and not model.error
        print(f"{case}: original verified by actual host; awaiting original reply window",flush=True)
        await peer.wait(lambda:bool(peer.posts.get("req-"+EVENT)),"actual first update")
        first=peer.posts["req-"+EVENT][0]["stream"]
        assert first["finish"] is False
        reference,=manage("status")["sessions"]
        assert reference["mode"]=="tools" and reference["threadId"]
        progress=(await peer.result(EVENT,134))["stream"]
        closed=time.monotonic()-started
        assert progress["id"]==first["id"] and progress["finish"] and "仍在" in progress["content"]
        assert closed>=119 and not peer.notices
        observed=peer.posts["req-"+EVENT]
        assert all(OPENING not in p["stream"]["content"] and model.final not in p["stream"]["content"] for p in observed)
        request_count=1 if model.png else 2
        assert media.fetches==1 and model.requests==request_count
        await peer.wait(lambda:receipt(root)["delivery"].get("progress")=="confirmed","durable passive ACK")

        if case=="revoked":
            await setting("-",6)
        if case=="stopped":
            await peer.emit("stop-late-file","/stop")
            assert "停止" in (await peer.result("stop-late-file"))["stream"]["content"]
            assert receipt(root)["stop"]
        if case=="new-generation":
            peer.active.close()
            await peer.wait(lambda:peer.auths==2 and peer.active is not None,"new socket generation",12)

        model.release.set()
        await peer.wait(lambda:model.finished or model.error,"real model returned final result")
        assert model.finished and not model.error
        expect_notice=case in {"confirmed","lost-ack","png"}
        expected_final_status="unknown" if case=="lost-ack" else "confirmed" if expect_notice else None
        if expect_notice:
            await peer.wait(lambda:len(peer.notices)==1,"automatic completion to original owner",8)
            notice,=peer.notices
            assert notice["chatid"]==MEMBER and notice["markdown"]["content"]=="WeCode 任务已完成。\n\n"+model.final
            await peer.wait(lambda:receipt(root)["delivery"].get("final")==expected_final_status,"durable original notice delivery",10)
            if case=="lost-ack":
                await peer.wait(lambda:peer.auths==2 and peer.active is not None,"lost ACK retired the original generation",10)
        else:
            await asyncio.sleep(5)  # Beyond the positive first observation.
            assert not peer.notices
        # Outcome reads, including several after the passive window, never redownload.
        assert media.fetches==1 and model.requests==request_count
        before_replay=len(peer.notices)
        replay_fetched=0
        if case in {"confirmed","lost-ack"}:
            await peer.emit(EVENT,"",req="late-original-redelivery",file=True)
            await peer.wait(lambda:media.fetches==2,"explicit same file redelivery")
            # Same external ID, different original bytes: cannot obtain a second task/key.
            media.ciphertext=encrypt(b"wrong original, same event")
            await peer.emit(EVENT,"",req="late-wrong-bytes",file=True)
            await peer.wait(lambda:media.fetches==3,"explicit different file redelivery")
            replay_fetched=2
        await peer.emit("verify-after-window","/status")
        final=(await peer.result("verify-after-window"))["stream"]["content"]
        if case=="stopped":
            assert "停止" in final and model.final not in final
        else:
            assert final=="已完成。\n"+model.final and OPENING not in final
        assert before_replay==len(peer.notices)==int(expect_notice) and not peer.error
        assert "late-original-redelivery" not in peer.posts and "late-wrong-bytes" not in peer.posts
        assert media.fetches==1+replay_fetched and model.requests==request_count
        original=receipt(root)
        assert original["delivery"].get("final")==expected_final_status
        assert original["delivery"]["progress"]=="confirmed"
        return dict(case=case,over_window_s=round(closed,3),ordinary_thread=True,
                    first_reply=first["content"],terminal_callback_count=sum(x["stream"]["finish"] for x in observed),
                    actual_notifications=len(peer.notices),observed_original_recipient=expect_notice,
                    final_delivery_receipt=expected_final_status,manual_readback_equals_final=case!="stopped",
                    original_stop_receipt=original["stop"],socket_generations=peer.auths,
                    model_fixed_requests=model.requests,original_file_reads=1,automatic_extra_media_fetches=0,
                    explicit_redelivery_fetches=replay_fetched,provisional_on_wire=False,original_sha256=sha,
                    real_wecom=False,real_model=False)
    return exercise

async def main(args):
    file_fixture.FileModel=HoldModel
    if args.case=="lost-ack":
        ordinary_media.Synthetic=lambda:WeCom("lost_ack")
    args.files=True
    with tempfile.TemporaryDirectory(prefix="wecode-native-late-file-") as tmp:
        root=Path(tmp).resolve()
        file_fixture.exercise=exercise_for(args.case,root)
        return await asyncio.wait_for(ordinary_media.run(root,args),178)

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher",type=Path,required=True)
    parser.add_argument("--fixture-bin",type=Path,required=True)
    parser.add_argument("--case",choices=("baseline","confirmed","revoked","stopped","new-generation","lost-ack","png"),required=True)
    parser.add_argument("--result",type=Path,required=True)
    args=parser.parse_args()
    out=json.dumps(asyncio.run(main(args)),ensure_ascii=False,indent=2)+"\n"
    args.result.write_text(out)
    print(out,end="")
