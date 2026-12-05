"""Pair the same synthetic owner in the same working directory using real installed Web setup."""
import asyncio
import json
from pathlib import Path
from installed import DUMMY, MEMBER, write

async def enroll(root,base,web,peer,ws,media,state):
    # This installed fixture alone substitutes verified local endpoints.
    wire=state/'fixture-browser.json'
    write(wire,{'qr':f'127.0.0.1:{media.server_port}', 'bot':f'127.0.0.1:{ws}'})
    wire.chmod(0o600)
    p=await asyncio.create_subprocess_exec('node',str(Path(__file__).with_suffix('.mjs')),str(root),base,str(web),peer.bot,
         stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.PIPE)
    try:
        line=await asyncio.wait_for(p.stdout.readline(),30)
        if not line:
            raise AssertionError((await p.stderr.read()).decode(errors='replace')[-2400:])
        proof=json.loads(line)['pair']
        assert proof.startswith('/pair ') and len(proof)==38
        await peer.emit('prove-pair-'+str(peer.auths),proof,sender=MEMBER)
        assert await asyncio.wait_for(p.wait(),25)==0, (await p.stderr.read()).decode(errors='replace')[-2400:]
    finally:
        if p.returncode is None: p.kill();await p.wait()
    # Preserve the real new credential/owner/project/already-written slot. Only inject
    # test peers into that fixture's own private data; no grants or receipts are written here.
    settings, = (x for x in (state/'bots').glob('*/settings.json') if json.loads(x.read_bytes())['bot_id']==peer.bot)
    data=json.loads(settings.read_bytes())
    assert data['secret']==DUMMY and data['private_user']==MEMBER
    data.update(fixture_peer=f'127.0.0.1:{ws}',fixture_media_peer=f'127.0.0.1:{media.server_port}',
                fixture_media_ca=(root/'root.pem').read_text())
    write(settings,data);settings.chmod(0o600)
    return settings.parent
