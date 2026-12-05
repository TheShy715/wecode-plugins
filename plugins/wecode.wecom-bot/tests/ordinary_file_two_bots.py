"""Independent ordinary connections must not borrow each other's incoming PNG permission."""
import asyncio
from installed import BOT, MEDIA, TILE_SHA, Synthetic

async def exercise(peer,media,model,setting,manage,pair,cleanup):
    other=Synthetic('fixture.second');server=await asyncio.start_server(other.conn,'127.0.0.1',0)
    port=server.sockets[0].getsockname()[1];model.calls=0
    try:
        await setting(MEDIA,6)  # A only
        b=await pair(other,port)
        cleanup.append(b.name)
        assert manage('start',b.name)['start_requested']
        await other.wait(lambda:other.active is not None,'second owner connection live')
        def counts(): return model.calls,media.fetches
        async def send(endpoint,event,approved):
            before=counts();await endpoint.emit(event,'',file=True);answer=(await endpoint.result(event))['stream']
            assert answer['finish']
            if approved:
                assert answer['content']=='PNG '+TILE_SHA+' ff00000000ff'
                assert counts()==(before[0]+1,before[1]+1)
            else:
                assert '未下载或提交' in answer['content']
                assert counts()==before
        assert peer.active is not None and other.active is not None
        await send(peer,'same-input-id',True)
        await send(other,'same-input-id',False)
        a=cleanup[0]
        assert len(manage('status',a)['sessions'])==1 and not manage('status',b.name)['sessions']
        await setting(MEDIA,6,target_label='机器人 2')   # operator grants B
        await send(other,'own-grant',True)
        assert manage('status',a)['sessions'][0]['threadId']!=manage('status',b.name)['sessions'][0]['threadId']
        await setting('-',6,target_label='机器人 1')     # operator revokes only A
        await send(peer,'after-a-revoked',False)
        await send(other,'after-a-revoked',True)
        assert model.calls==3 and len(model.images)==3 and media.fetches==3
        return dict(distinct_paired_bots=2,same_owner_project_https_origin=True,
            simultaneous_supervised_connections=2,same_message_id_not_global=True,
            second_without_grant_fetches=0,second_without_grant_dispatches=0,
            first_after_own_revocation_fetches=0,second_after_first_revocation_delivered=True,
            distinct_native_threads=True,model_calls=model.calls,verified_original_fetches=media.fetches,
            original_png_sha256=TILE_SHA,model_pixels=model.images[0]['rgb'],real_model=False,real_wecom=False)
    finally:
        if len(cleanup)>1:
            manage('stop',cleanup[-1])
        server.close();await server.wait_closed()
