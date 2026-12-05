"""Replay the same original as image/file, through a real prior and current installed author."""
import asyncio
import hashlib
import http.server
import json
import threading

from installed import (CIPHERTEXT, MEDIA, PKG, TEST_KEY, TILE, TILE_SHA, dumped,
                       run, sha, tile_receipt)
from ordinary_input_file import encrypt


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        req=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert MEDIA not in dumped(req) and TEST_KEY not in dumped(req)
        msgs=req["messages"]
        pos=max(i for i,m in enumerate(msgs) if m["role"]=="user")
        user=msgs[pos]["content"]
        self.server.calls+=1
        if isinstance(user,list):
            tile=tile_receipt(user,req,expected_caption=None)
            self.server.images.append(tile)
            msg={"role":"assistant","content":"PNG "+tile["sha256"]+" "+tile["rgb"]}
        else:
            assert "文本附件" in user,user
            pages=[json.loads(m['content']) for m in msgs[pos+1:] if m['role']=='tool']
            if not pages:
                msg={"role":"assistant","tool_calls":[{"id":"read-file","type":"function",
                    "function":{"name":"read_input_file","arguments":dumped({"offset":0,"max_bytes":4096})}}]}
            else:
                value=pages[-1].get('value',pages[-1]);assert value['status']=='ok'
                raw=value['text'].encode('utf8');assert hashlib.sha256(raw).hexdigest()==value['sha256']
                msg={"role":"assistant","content":"TEXT "+value["sha256"]}
        response=dumped({'id':'synthetic-original','choices':[{'index':0,'message':msg,
            'finish_reason':'tool_calls' if 'tool_calls' in msg else 'stop'}]}).encode()
        self.send_response(200);self.send_header('Content-Type','application/json')
        self.send_header('Content-Length', str(len(response)));self.end_headers();self.wfile.write(response)


async def exercise(tui,peer,media,model,setting,manage,old,app,launcher,profile,root,env,pair=None):
    old_manifest=json.loads((old/'plugin.json').read_bytes())
    current=json.loads((root/'candidate/plugin.json').read_bytes())['version']
    prior=old_manifest['version']
    assert prior=='0.1.11' and current=='0.1.12'
    former=json.loads(run([app,'plugin-packages','install',root/'packages',old],env))
    model.calls=0
    async def select(version):
        # Change selections through the normal installed product, not by editing state.
        manage('stop')
        await peer.wait(lambda:peer.active is None,'old connection closed')
        await asyncio.to_thread(run,[launcher,'plugins','--profile',profile,'--json','enable',PKG+'@'+version],env)
        state=json.loads(run([app,'plugin-instances','show',root/'selection.db','local'],env))['requested']
        assert [v['version'] for v in state['selection']['enabled'] if v['id']==PKG]==[version]
        # A replaced author intentionally invalidates the old manager view; reopen
        # that installed row instead of reusing a stale action or private setup.
        await tui.wait('已启用的插件有变动')
        await tui.select(PKG)
        view=await tui.wait(('添加机器人','管理连接'))
        if '添加机器人' not in view: await tui.select('管理连接')
        before=peer.auths;manage('start')
        await peer.wait(lambda:peer.active is not None and peer.auths==before+1,'selected author connected')
        return state['revision']
    async def expect_file_rejected(event, reached, words='未读取'):
        before=(model.calls,media.fetches); await peer.emit(event,'',file=True)
        reply=(await peer.result(event))['stream']
        assert reply['finish'] and words in reply['content'],reply
        assert (model.calls,media.fetches)==(before[0],before[1]+reached)
    async def barrier(event):
        await peer.emit(event,'/status');await peer.result(event)
    if pair is not None:
        return await rebind_journey(tui,peer,media,model,setting,manage,root,prior,current,select,
                                    expect_file_rejected,pair,former['sha256'])
    revisions=[]
    revisions.append(await select(prior))
    await setting(MEDIA,6)
    await expect_file_rejected('old-file',1)
    revisions.append(await select(current))
    await expect_file_rejected('upgraded-old-grant',1)
    # The new local setup must actually name both newly allowed forms.
    async def confirm_copy():
        assert 'UTF-8 文本' in tui.screen() and '静态 PNG 文件' in tui.screen()
    await setting(MEDIA,6,before_apply=confirm_copy)
    await setting(MEDIA,5)
    answer="PNG "+TILE_SHA+" ff00000000ff"
    await peer.emit('image-entry',TILE,image=True)
    assert (await peer.result('image-entry'))['stream']['content']==answer
    await peer.emit('file-entry','',file=True)
    assert (await peer.result('file-entry'))['stream']['content']==answer
    assert len(model.images)==2 and all(i['sha256']==TILE_SHA for i in model.images)
    assert len(manage('status')['sessions'])==1
    before=(model.calls,media.fetches)
    await peer.emit('other-sender','',sender='different-owner',file=True)
    await barrier('barrier-owner')
    assert before==(model.calls,media.fetches) and 'req-other-sender' not in peer.posts
    await peer.emit('file-entry','',req='repeat-file',file=True)
    await peer.wait(lambda:media.fetches==before[1]+1,'redelivery validated')
    await barrier('barrier-repeat')
    assert model.calls==before[0] and 'repeat-file' not in peer.posts
    # A repeat of the same event in a different envelope is not a new input.
    await peer.emit('file-entry','',req='different-kind',image=True)
    await peer.wait(lambda:media.fetches==before[1]+2,'different envelope inspected')
    await barrier('barrier-kind')
    assert model.calls==before[0] and 'different-kind' not in peer.posts
    gate=media.hold_response=threading.Event();base=media.fetches
    async def hold():
        await peer.emit('during-revoke','',file=True)
        await peer.wait(lambda:media.fetches==base+1,'in-flight file admitted')
    try:
        await setting('-',6,before_apply=hold)
    finally:
        gate.set()
    assert '没有提交' in (await peer.result('during-revoke'))['stream']['content']
    assert model.calls==before[0]
    await expect_file_rejected('revoked-file',0,'未下载或提交')
    await setting(MEDIA,6)
    revisions.append(await select(prior))
    await expect_file_rejected('rolled-back-png',1)
    text='  rollback 文本\r\n'.encode();media.ciphertext=encrypt(text)
    await peer.emit('rolled-back-text','',file=True)
    assert (await peer.result('rolled-back-text'))['stream']['content']=='TEXT '+hashlib.sha256(text).hexdigest()
    assert model.calls==before[0]+2
    # The old UI rewrites the same origin with its own text-only writer. It
    # must not resurrect a previously granted image permission on re-upgrade.
    await setting('-',6)
    await setting(MEDIA,6)
    revisions.append(await select(current))
    media.ciphertext=CIPHERTEXT
    await expect_file_rejected('text-source-regranted-on-old-author',1)
    return dict(prior_author=prior, candidate_author=current, old_package=former['sha256'],
        prior_fixture_binary=sha(old/old_manifest['entry']), selection_revisions=revisions,
        actual_input_png_sha256=TILE_SHA,model_decoded_pixel_bytes=model.images[0]['rgb'],
        original_image_and_png_file_same=True,legacy_grant_png_dispatches=0,
        changed_duplicate_kind_dispatches=0,same_file_duplicate_dispatches=0,foreign_sender_fetches=0,
        in_flight_revocation_dispatches=0,revoked_fetches=0,rollback_text_original_read=True,
        rollback_png_dispatches=0, old_version_regrant_png_dispatches=0, model_requests=model.calls,wire_connections=peer.auths,
        real_wecom=False,real_model=False)

async def rebind_journey(tui,peer,media,model,setting,manage,root,prior,current,select,
                         expect_file_rejected,pair,old_seal):
    import os
    from owner_workspace_ui import accepted
    state,=(root/'packages/.wecode-managed-v1/data-v1').iterdir()
    slot,=(state/'bots').iterdir()
    record=slot/'owner-project.json'
    grant=slot/'input-file-origins-v1.json'
    pinned_path=slot/'file-png-pairing.link'
    async def png_ok(event):
        n=model.calls
        await peer.emit(event,'',file=True)
        assert (await peer.result(event))['stream']['content']=='PNG '+TILE_SHA+' ff00000000ff'
        assert model.calls==n+1
    async def reset_author(is_modern):
        manage('stop'); await peer.wait(lambda:peer.active is None,'stop before unpair')
        await tui.select('机器人 1',key='Tab'); await tui.select('解绑')
        await tui.wait('确定解绑吗'); tui.keys('Enter'); await tui.wait('已解绑')
        assert not (slot/'settings.json').exists()
        if is_modern:
            assert not grant.exists() and not pinned_path.exists()
        tui.keys('Escape'); await tui.wait('添加机器人')
        assert await pair()==slot
        await tui.wait('机器人 1')
        count=peer.auths;manage('start')
        await peer.wait(lambda:peer.active is not None and peer.auths==count+1,'re-paired connection')
    await setting(MEDIA,6)
    await png_ok('allowed-prior-to-old-repair')
    first=accepted(root); original=record.read_bytes(); source=grant.read_bytes()
    assert set(json.loads(original))=={'policy','source','binding','project'}
    rev1=await select(prior)
    with record.open('rb') as first_record:
        await reset_author(is_modern=False)
        assert original==record.read_bytes() and accepted(root)==first and grant.read_bytes()==source
        assert not os.path.samestat(os.fstat(first_record.fileno()),record.stat())
    rev2=await select(current)
    n=model.calls;await expect_file_rejected('same-owner-old-repair',1);assert model.calls==n
    await setting(MEDIA,6); await png_ok('explicitly-reallowed-after-old-pair')
    await reset_author(is_modern=True)
    await expect_file_rejected('new-author-repair',0,'未下载或提交')
    await setting(MEDIA,6); await png_ok('explicitly-reallowed-after-new-pair')
    return dict(previous_author=prior,candidate=current,prior_seal=old_seal,
        same_ordinary_host=True,same_bot_owner_project_and_ticket=True,
        legacy_pair_record_equal_content_replaced_object=True,legacy_file_grant_unchanged=True,
        old_author_repair_png_dispatches=0,new_author_unbind_clears_file_grant_and_witness=True,
        new_author_repair_without_grant_fetches=0,successful_explicitly_permitted_pngs=len(model.images),
        actual_input_png_sha256=TILE_SHA,pixels=model.images[0]['rgb'],
        selection_revisions=[rev1,rev2],model_requests=model.calls,subscriptions=peer.auths,
        real_wecom=False,real_model=False)
