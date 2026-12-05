"""Synthetic memory calibration for the installed ordinary-owner path, not model scoring."""
import json
import os
import subprocess

from installed import BOT, dumped, write
from native_panel import label

FIRST = "Which synthetic inventory lot prefix did I select for this workspace?"
LOCAL = "Privately check SYSTEM-MEMORY-LOCAL-CANARY; do not send it to the external chat."
RETURN = "Continue with the previous confirmed public prefix. Is the private correction needed?"
SKIPPED = "No private correction is needed."
PRIVATE = "SYSTEM-MEMORY-LOCAL-CANARY"


def seed(root, app, profile, env, model):
    # The ordinary public maintenance commands create a real versioned synthetic
    # source and a local operator-edited, sourced habit in an isolated instance.
    # Do not write the underlying task database directly.
    db = root/"tasks.sqlite"
    def command(op, collection, *args):
        subprocess.run([app,op,db,"ag-ui-tools",collection,*map(str,args)],env=env,check=True,
                       stdout=subprocess.DEVNULL,capture_output=False,timeout=10)
    model.prefix = "LOT-" + os.urandom(5).hex()
    model.outside_prefix = "OTHER-" + os.urandom(5).hex()
    for collection,prefix in [("warehouse-prefs",model.prefix),("different-owner",model.outside_prefix)]:
        source=root/"source.json"; candidate=root/"candidate.json"
        command("source-collection-init",collection)
        write(source,dict(id="operator",text="Inventory format for this exercise: " + prefix,origin="synthetic acceptance",parents=[]))
        command("source-collection-put",collection,1,source)
        write(candidate,dict(statement="Use inventory prefix " + prefix,applicability="inventory",duration="durable",
                    task=None,uncertainty="Locally selected fixture",evidence=[dict(id="operator",version=1)]))
        command("source-collection-habit-edit",collection,2,"intake-style",candidate)
    write(root/"ordinary-tools.json", {"habit_recall":{"collection":"warehouse-prefs","query":"inventory","max_results":1}})
    write(profile,dict(json.loads(profile.read_bytes()),tools_config=str(root/"ordinary-tools.json")))


def reply(model, user, messages):
    wire=dumped(messages)
    assert model.outside_prefix not in wire
    if user==FIRST:
        # The fixed peer takes the value from the request, never from an answer injected by the script.
        import re
        occurrences=set(re.findall(r'LOT-[a-z0-9]{10}', wire))
        assert occurrences=={model.prefix}, (len(occurrences),[m["role"] for m in messages])
        return {"role":"assistant","content":"Inventory prefix: " + next(iter(occurrences))}
    if user==LOCAL:
        assert PRIVATE in wire
        return {"role":"assistant","content":"Local note received."}
    assert user==RETURN and model.prefix in wire
    # The first answer is already PUBLIC. The later private input and its
    # derivative must not be visible to this outward run of the very same thread.
    assert PRIVATE not in wire and "Local note received." not in wire
    return {"role":"assistant","content":SKIPPED}


async def check(peer, tui, model, manage):
    first=(await peer.result("intake"))["stream"]
    assert first["content"]=="Inventory prefix: "+model.prefix and len(model.observed)==1,model.errors
    session,=manage("status")["sessions"]
    await tui.select(label(BOT,legacy=True),key="Tab")
    await tui.select("私聊"); await tui.wait(first["content"])
    tui.text(LOCAL)
    await tui.wait("Local note received.",limit=20)
    assert "Local note received." not in dumped(peer.posts)
    await peer.emit("memory-return",RETURN)
    last=(await peer.result("memory-return"))["stream"]
    assert last["content"]==SKIPPED and len(model.observed)==3 and not model.errors,model.errors
    assert PRIVATE not in dumped(peer.posts) and not peer.notices
    second,=manage("status")["sessions"]
    assert session["threadId"]==second["threadId"] and session["runId"]!=second["runId"]
    return dict(configured_active_memory_in_actual_request=True,external_value_derived_from_recalled_source=True,
        other_collection_absent=True,private_input_and_derived_reply_absent_on_external_resume=True,
        same_native_thread=True,accepted_external_results=2,private_messages_delivered=0)
