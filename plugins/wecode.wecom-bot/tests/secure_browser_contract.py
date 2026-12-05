"""Check the optional package declaration on an installed host, not just a parsed JSON file."""
import json, subprocess, sys, time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener
from installed import api, port, run, write


def declarations(root, launcher, app, env, profile, pre_hardening):
    root.mkdir()
    work=root/'work';work.mkdir()
    store=root/'packages';db=root/'selection.db';choice=root/'selection.json'
    run([app,'plugin-packages','init-managed',store],env)
    variants={}
    for case, declaration in [('absent',None),('unknown',{'format':2}),('long',{'format':1})]:
        package=f'fixture.setup.{case}'; version='v'*3000 if case=='long' else 'v1'
        source=root/case;source.mkdir(); marker=root/(case+'-started')
        name=package+'.control'
        write(source/'plugin.json',{'format':1,'id':package,'version':version,'entry':'author',
              'host_requires':['background.service.v1'],'provides':[{'name':s,'api_major':1} for s in [name,package+'.background']]})
        write(source/'management-panel.json',{'format':1,'service':name,'command':'manage','key_field':'key','operation_field':'op','actions':[]})
        write(source/'commands.json',{'format':1,'commands':[{'service':name,'api_major':1,'name':'manage','description':'Fixture selection.'}]})
        if declaration is not None:write(source/'local-web-setup.json',declaration)
        author=source/'author'
        author.write_text(f"""#!{sys.executable}
import json,sys
from pathlib import Path
if sys.argv[1:]==['--wecode-local-web-setup']:
    Path({str(marker)!r}).touch(); sys.exit(0)
def send(m): print(json.dumps(dict(version=1,message=m)),flush=True)
i=json.loads(sys.stdin.readline())['message']
send(dict(kind='ready',provider=i['provider'],package_version=i['package_version']))
r=json.loads(sys.stdin.readline())['message']['request']
assert r['method']=='management.list'
send(dict(kind='result',address=r['address'],outcome=dict(status='succeeded',value=dict(rows=[]))))
""")
        author.chmod(0o700)
        seal=json.loads(run([app,'plugin-packages','install',store,source],env))['sha256']
        variants[case]=(package,version,marker,seal)
    write(choice,{'instance':'local','enabled':[{'id':pkg,'version':v} for pkg,v,_,_ in variants.values()],'providers':[]})
    run([app,'plugin-instances','save',db,0,choice,'--store',store],env)
    cfg=json.loads(profile.read_bytes());cfg.update(port=port(),working_directory=str(work),
        plugins={'instance':'local','instances_db':str(db),'package_store':str(store)})
    path=root/'profile.json';write(path,cfg);path.chmod(0o600)
    base='http://127.0.0.1:'+str(cfg['port']);opener=build_opener(ProxyHandler({}))
    with (root/'service.log').open('wb') as out:
        p=subprocess.Popen([launcher,'serve','--profile',path],env=env,stdin=subprocess.DEVNULL,stdout=out,stderr=out)
        try:
            evidence={}
            for case,(pkg,version,marker,seal) in variants.items():
                endpoint=f'/api/instances/local/plugin-management/{pkg}'
                for _ in range(140):
                    assert p.poll() is None,'fixture host ended early'
                    try:view=api(base,endpoint);break
                    except HTTPError as e:
                        if e.code!=503:raise
                        time.sleep(.06)
                    except OSError:time.sleep(.06)
                else:raise AssertionError('fixture host not ready')
                identity=view['identity']
                assert identity['package']==pkg and identity['version']==version and identity['sha256']==seal
                assert view['local_web_setup'] is (case=='long')
                shown=identity if pre_hardening else {k:identity[k] for k in ('sha256','revision')}
                headers={
                    'content-type':'application/json','x-wecode-local-request':'1','Origin':base,'Sec-Fetch-Site':'same-origin'}
                req=Request(base+endpoint+'/local-setup',json.dumps(shown).encode(),headers=headers)
                try:
                    with opener.open(req,timeout=15) as reply:status=reply.status
                except HTTPError as e:status=e.code
                assert status==(204 if case=='long' else 404),(case,status)
                assert marker.exists() is (case=='long')
                evidence[case]={'readableList':True,'localWebSetup':view['local_web_setup'],'routeStatus':status,'launched':marker.exists()}
                if case=='long':
                    errors={}
                    for key, fields in [('wrong_type',{'revision':'sample-invalid-revision'}),('over_limit',{'sha256':'0'*2500})]:
                        mismatch=Request(req.full_url,json.dumps({**shown,**fields}).encode(),headers=headers)
                        try:
                            with opener.open(mismatch,timeout=10):raise AssertionError('invalid selection accepted')
                        except HTTPError as err: errors[key]={'status':err.code,'echoedInput':b'sample-invalid-revision' in err.read()}
                    assert errors['wrong_type']['status']==422,errors
                    if not pre_hardening:assert errors=={'wrong_type':{'status':422,'echoedInput':False},'over_limit':{'status':413,'echoedInput':False}}
                    evidence[case].update(versionBytes=len(version),postBytes=len(req.data),routeErrors=errors)
            return evidence
        finally:
            if p.poll() is None:p.terminate();p.wait(timeout=15)
