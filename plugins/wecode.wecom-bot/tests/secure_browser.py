"""Installed W-259 private Web setup using ordinary /plugins and a fresh, isolated Chrome.
Requires the installed candidate launcher, fixture-feature native author and host's Web devDependencies.
The opener is replaced in the fixture to never touch the operator's browser; real upstreams are never used.
"""
import argparse, asyncio, http.server, json, os, sqlite3, subprocess, tempfile, threading
from pathlib import Path
from installed import BOT, DUMMY, MEMBER, PKG, Synthetic, api, binary_setup, sha
from secure_browser_contract import declarations


class Upstream(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith('/ai/qc/generate?'):
            self.server.generates += 1
            data = {'scode':'synthetic-qr-session','auth_url':'https://work.weixin.qq.com/ai/qc/fixture'}
        elif self.path.startswith('/ai/qc/query_result?'):
            data = {'status':'success','bot_info':{'botid':'fixture.scan','secret':DUMMY}} if self.server.scanned.is_set() else {'status':'waiting'}
        else:
            self.send_error(404);return
        body=json.dumps({'data':data}).encode()
        self.send_response(200);self.send_header('content-type','application/json');self.send_header('content-length',str(len(body)));self.end_headers();self.wfile.write(body)
    def do_POST(self):
        self.server.models += 1; self.send_error(503)
    def log_message(self,*_): pass


async def journey(opts, root):
    launcher=Path(json.loads(subprocess.check_output([opts.launcher,'plugin-kit']))['app']).parent/'wecode'
    upstream=http.server.ThreadingHTTPServer(('127.0.0.1',0),Upstream)
    upstream.generates=upstream.models=0;upstream.scanned=threading.Event()
    threading.Thread(target=upstream.serve_forever,daemon=True).start()
    peer=Synthetic(BOT); listener=await asyncio.start_server(peer.conn,'127.0.0.1',0)
    ws=listener.sockets[0].getsockname()[1]
    home=root/'home';home.mkdir()
    env={k:os.environ[k] for k in ('PATH','TMPDIR','LANG') if k in os.environ}
    env.update(HOME=str(home),PYTHONDONTWRITEBYTECODE='1')
    app,profile,_,seal,base=binary_setup(root,opts.fixture_bin,launcher,upstream,ws,env,seed=False)
    r,w=os.pipe();host=None;node=None;private_values={DUMMY.encode()}
    async def read_control():
        with os.fdopen(r,'rb') as stream:
            while line:=await asyncio.to_thread(stream.readline):
                m=json.loads(line)
                if m.get('use')=='fixture.scan':peer.bot='fixture.scan'
                elif m.get('scan') is True:upstream.scanned.set()
                elif 'observed' in m:private_values.update(s.encode() for s in m['observed'])
                else:
                    proof=m['pair'];await peer.emit('proof-'+str(peer.auths),proof,sender=MEMBER)
    log=root/'service.log';out=opts.out
    if out:out.mkdir(parents=True,exist_ok=True)
    with log.open('wb') as output:
        try:
            host=subprocess.Popen([launcher,'serve','--profile',profile],env=env,stdin=subprocess.DEVNULL,stdout=output,stderr=output)
            for _ in range(150):
                assert host.poll() is None,'test host stopped during initialization'
                try:view=await asyncio.to_thread(api,base,f'/api/instances/local/plugin-management/{PKG}');break
                except OSError:await asyncio.sleep(.1)
            else:raise RuntimeError('installed management page did not become available')
            assert view.get('local_web_setup') is True and view['identity']['sha256']==seal and not view['rows']
            data,=list((root/'packages'/'.wecode-managed-v1'/'data-v1').iterdir())
            only_fixture=data/'fixture-browser.json'
            only_fixture.write_text(json.dumps({'qr':f'127.0.0.1:{upstream.server_port}','bot':f'127.0.0.1:{ws}'}));only_fixture.chmod(0o600)
            node=await asyncio.create_subprocess_exec('node',str(Path(__file__).with_name('browser_setup.mjs')),str(root),base,str(opts.wecode_web.resolve()),str(w),str(out) if out else '', 'pre-hardening' if opts.pre_hardening else 'final-smoke' if opts.compact_smoke else 'final',pass_fds=(w,),stdout=asyncio.subprocess.PIPE)
            os.close(w);w=None
            result,_=await asyncio.wait_for(asyncio.gather(node.stdout.read(),read_control()),100)
            assert await node.wait()==0,'isolated browser journey failed'
            evidence=json.loads(result)
            rows=api(base,f'/api/instances/local/plugin-management/{PKG}')['rows']
            additions=0 if opts.compact_smoke else 2
            assert len(rows)==additions and all(not x['online'] for x in rows)
            settings=list(data.rglob('settings.json'))
            assert len(settings)==additions
            assert {json.loads(p.read_bytes())['bot_id'] for p in settings}==(set() if opts.compact_smoke else {BOT,'fixture.scan'})
            assert all((p.stat().st_mode&0o777)==0o600 and json.loads(p.read_bytes())['private_user']==MEMBER for p in settings)
            # Inspect only this generated test profile, never identity or logs from a real account.
            public=[p for p in root.rglob('*') if p.is_file() and 'isolated-chrome-profile' not in p.parts and (p==log or 'logs' in p.parts or any(x in p.name for x in ('.sqlite','.db','.log')))]
            assert len(private_values)==(3 if opts.compact_smoke else 9)
            for p in public:
                content=p.read_bytes()
                assert not any(value in content for value in private_values),'private setup material in a fixture host log or ledger'
            assert peer.auths==(1 if opts.compact_smoke else additions) and not peer.error and not peer.posts and not peer.notices
            assert upstream.models==0 and upstream.generates==(0 if opts.compact_smoke else 1)
            evidence.update({'installedAppSHA256':sha(app),'fixtureAuthorSHA256':sha(opts.fixture_bin),'fixturePackageSeal':seal,'pairedOwners':additions,'privateSettingsMode':'0600' if additions else None,'upstreamSubscriptionAcks':peer.auths,'modelRequests':0,'applicationPostsToWeCom':0,'bootstrapFilesAfterClose':len(list(root.rglob('.setup-*.html'))),'hostLogOrDatabaseSecretOrTicketObserved':False,'hostLogAndDatabaseFilesChecked':len(public)})
            if opts.compact_smoke:
                # Synthetic, separately-created persistent profile. Browser was cleanly closed,
                # restarted and closed again. No access to the operator's normal browser.
                user_data=root/'isolated-chrome-profile'
                needles=[x for v in private_values for x in (v,v.decode().encode('utf-16-le'),v.decode().encode('utf-16-be'))]
                checked=0;matches=[]
                for p in user_data.rglob('*'):
                    if not p.is_file() or p.is_symlink():continue
                    checked+=1
                    with p.open('rb') as src:
                        tail=b''
                        while chunk:=src.read(512*1024):
                            chunk=tail+chunk
                            if any(needle in chunk for needle in needles):
                                matches.append(p.relative_to(user_data).as_posix());break
                            tail=chunk[-128:]
                assert not matches,('known private marker persisted in these synthetic profile files',matches)
                login_rows=0;databases=0
                for p in (user_data/'Default').glob('Login Data*'):
                    if not p.is_file() or p.name.endswith(('-journal','-wal','-shm')):continue
                    with sqlite3.connect(p.as_uri()+'?mode=ro',uri=True) as db:
                        if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='logins'").fetchone():
                            databases+=1
                            login_rows+=db.execute('SELECT count(*) FROM logins').fetchone()[0]
                assert checked and databases and not login_rows
                evidence['disposablePersistentChrome']={'cleanExitAndRestart':True,'knownMarkersInASCIIScansOrUTF16Files':False,
                        'filesChecked':checked,'savedLoginTables':databases,'savedLoginRows':login_rows,'profileDeletedAfterCheck':True}
            evidence['optionalInstalledPackages']=await asyncio.to_thread(declarations,root/'contracts',launcher,app,env,profile,opts.pre_hardening)
            if out:(out/'secure-browser.json').write_text(json.dumps(evidence,indent=2,ensure_ascii=False)+'\n')
            print(json.dumps(evidence,ensure_ascii=False))
        finally:
            if w is not None:os.close(w);os.close(r)
            if node and node.returncode is None:node.kill();await node.wait()
            if host and host.poll() is None:host.terminate();await asyncio.to_thread(host.wait,15)
            listener.close();await listener.wait_closed();upstream.shutdown();upstream.server_close()


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launcher',type=Path,required=True);parser.add_argument('--fixture-bin',type=Path,required=True)
    parser.add_argument('--wecode-web',type=Path,required=True);parser.add_argument('--out',type=Path)
    parser.add_argument('--pre-hardening',action='store_true',help='record initial candidate handling of malformed requests without asserting the follow-up fix')
    parser.add_argument('--compact-smoke',action='store_true',help='exercise only the changed ordinary button/cancel path, sealed-route validation and long-version controls')
    args=parser.parse_args()
    if args.compact_smoke and args.pre_hardening:parser.error('compact smoke targets the final candidate')
    with tempfile.TemporaryDirectory(prefix='wecode-private-web-') as d:asyncio.run(journey(args,Path(d).resolve()))
