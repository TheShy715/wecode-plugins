// Invoked by secure_browser.py. All accounts, model and channel peers are synthetic.
// Open the OS bootstrap in an independent Chrome profile, not the owner's daily browser.
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {readdir,stat} from 'node:fs/promises';
import {writeSync} from 'node:fs';
import assert from 'node:assert/strict';
const [root,host,web,pfifo,shots,initialCandidate]=process.argv.slice(2);
const {chromium,expect}=createRequire(join(web,'package.json'))('@playwright/test');
const send=(message)=>writeSync(+pfifo,JSON.stringify(message)+'\n'); // anonymous synthetic-owner pipe, never a log
const secret='synthetic-not-a-credential', pkg='wecode.wecom-bot';
const path='/api/instances/local/plugin-management/'+pkg;
const smoke=initialCandidate==='final-smoke', profile=join(root,'isolated-chrome-profile');
const size={viewport:{width:1024,height:768}};
const ctx=smoke?await chromium.launchPersistentContext(profile,{channel:'chrome',...size})
  :await (await chromium.launch({channel:'chrome'})).newContext(size);
const browser=ctx.browser();
let external=0,privatePages=0;
const opens=[], confidential=new Set([secret]), publicData=[], responseChecks=[];
await ctx.route('**/*',route=>{
  const u=new URL(route.request().url());
  if(u.protocol==='file:'||u.protocol==='data:'||u.hostname==='127.0.0.1')return route.continue();
  external++;return route.abort();
});
ctx.on('request',r=>{
  const url=new URL(r.url());const h=r.headers();publicData.push(r.url(),h.referer||'');
  if(url.origin!==host){
    if(url.pathname==='/open'&&r.method()==='POST'){
      const boot=new URLSearchParams(r.postData()||'').get('t');if(boot)confidential.add(boot);
    }
    if(url.pathname==='/step'&&h['x-wecode-setup'])confidential.add(h['x-wecode-setup']);
    return;
  }
  publicData.push(r.postData()||'',JSON.stringify(h));
  if(url.pathname===path+'/local-setup'&&r.method()==='POST')opens.push(r.postDataJSON());
});
ctx.on('response',r=>{
  const u=new URL(r.url()),h=r.headers();
  if(u.origin!==host&&u.pathname==='/open'&&r.status()===200){
    privatePages++;assert.equal(h['cache-control'],'no-store');assert.equal(h['referrer-policy'],'no-referrer');
  }
  if(u.origin===host&&u.pathname.startsWith('/api/')&&(h['content-type']||'').includes('application/json'))
    responseChecks.push(r.text().then(t=>{publicData.push(t);}).catch(()=>{}));
});
const page=await ctx.newPage();
async function files(dir){return (await readdir(dir,{recursive:true})).filter(n=>/(^|\/)\.setup-[^/]+\.html$/.test(n)).map(n=>join(dir,n));}
const modes=smoke?["cancel"]:["cancel","manual","qr","close"];
let savedPrivateOrigin;
try{
  await page.goto(host+'/?instance=local');
  await page.getByRole('button',{name:'设置与扩展',exact:true}).click();
  await page.getByRole('tab',{name:'插件与工具'}).click();
  await page.getByText('官方插件 · 安装与更新',{exact:true}).click();
  await page.getByText('管理连接与会话',{exact:true}).click();
  const panel=page.getByRole('region',{name:'企微机器人',exact:true});
  const add=panel.getByRole('button',{name:initialCandidate==='pre-hardening'?/添加机器人/:/^添加连接$/});
  await expect(add).toBeEnabled();
  const initial=await page.evaluate(async p=>(await fetch(p,{headers:{'x-wecode-local-request':'1'}})).json(),path);
  assert.equal(initial.local_web_setup,true);assert.equal(initial.rows.length,0);
  const outcomes=[];
  for(const mode of modes){
    if(mode==='qr')send({use:'fixture.scan'});
    await add.click();
    await expect(panel.getByText(/请在这台电脑上新打开/)).toBeVisible();await expect(add).toBeDisabled();
    const store=join(root,'packages');
    await expect.poll(async()=>(await files(store)).length).toBe(1);
    const [f]=await files(store);assert.equal((await stat(f)).mode&0o777,0o600);
    const tab=await ctx.newPage();await tab.goto(pathToFileURL(f).href);
    await expect(tab.getByRole('heading',{name:'添加企微机器人'})).toBeVisible();
    // A tab closed before its first normal /step may not expose a request event to
    // Playwright. Count that ephemeral credential in the privacy audit regardless.
    const tabToken=await tab.locator('script').evaluateAll(scripts=>scripts.map(s=>s.textContent.match(/let token='([a-f0-9]{64})'/)?.[1]).find(Boolean));
    assert.equal(tabToken?.length,64);confidential.add(tabToken);
    const pOrigin=new URL(tab.url()).origin;
    assert.notEqual(pOrigin,host);assert.equal(new URL(pOrigin).hostname,'127.0.0.1');
    assert.equal(new URL(tab.url()).search,'');assert.equal(new URL(tab.url()).hash,'');savedPrivateOrigin=pOrigin;
    await expect.poll(async()=>(await files(store)).length).toBe(0); // redeemed exactly once
    if(mode==='cancel'||mode==='close'){
      await tab.getByRole('button',{name:'手动填写'}).click();
      await tab.getByLabel('Bot ID').fill('uncommitted');
      await tab.getByLabel('Bot Secret').fill(secret);
      if(mode==='cancel'){
        if(smoke){
          // Submit a synthetic credential (not merely type it), stop on the local owner's
          // pairing challenge and cancel without granting authority or writing a credential.
          await tab.getByLabel('Bot ID').fill('fixture.bot');
          await tab.getByRole('button',{name:'验证并配对'}).click();
          await expect(tab.locator('code')).toBeVisible();
        }
        await tab.getByRole('button',{name:'取消',exact:true}).click();await expect(tab.getByRole('status')).toContainText('已取消');
      }
      else {await tab.close();}
    }else{
      if(mode==='manual'){
        if(shots)await tab.locator('main').screenshot({path:join(shots,'private-setup-choices.png')});
        await tab.getByRole('button',{name:'手动填写'}).click();
        await tab.getByLabel('Bot ID').fill('fixture.bot');
        await tab.getByLabel('Bot Secret').fill(secret);
        await tab.getByRole('button',{name:'验证并配对'}).click();
      }else{
        await tab.getByRole('button',{name:'扫码添加'}).click();
        const qr=tab.getByRole('img',{name:'请使用手机企业微信扫描此二维码'});
        await expect(qr).toBeVisible();
        assert(await qr.evaluate(e=>e.complete&&e.naturalWidth>=100&&e.naturalHeight===e.naturalWidth));
        send({scan:true});
      }
      const proof=tab.locator('code');await expect(proof).toBeVisible();
      const code=await proof.textContent();assert(/^\/pair [a-f0-9]{32}$/.test(code));
      send({pair:code}); // Test user sends the actual once-only code to its synthetic private bot.
      await expect(tab.getByRole('status')).toContainText('机器人已添加');
      assert.equal(await tab.locator('input[type=password]').inputValue(),'');
      assert.equal(await tab.evaluate(()=>localStorage.length+sessionStorage.length),0);
      assert.equal((await ctx.cookies(pOrigin)).length,0);
    }
    if(!tab.isClosed())await tab.close();
    await expect(add).toBeEnabled({timeout:12000});
    const expected=mode==='cancel'?0:mode==='manual'?1:2;
    await expect(panel.getByText(new RegExp('^'+expected+' 项'))).toBeVisible();
    outcomes.push({mode,managedRows:expected});
  }
  if(smoke)await expect(panel.getByText(/本机设置已结束。请核对下方连接列表/)).toBeVisible();
  // A new HTTP actor cannot mistake an old visible seal or revision for the installed one.
  const controls=await page.evaluate(async ({path,identity,legacy})=>{
    const shown = legacy?identity:{sha256:identity.sha256,revision:identity.revision};
    const marker='sample-invalid-revision';
    const post=async id=>{
      const r=await fetch(path+'/local-setup',{method:'POST',headers:{'content-type':'application/json','x-wecode-local-request':'1'},body:JSON.stringify(id)});
      const text=await r.text();return {status:r.status,echo:text.includes(marker)};
    };
    return {stale:[await post({...shown,sha256:'0'.repeat(64)}),await post({...shown,revision:identity.revision+1})],
      malformed:await post({...shown,revision:marker}),oversized:await post({...shown,sha256:'0'.repeat(2500)})};
  },{path,identity:initial.identity,legacy:initialCandidate==='pre-hardening'});
  assert.deepEqual(controls.stale,[{status:409,echo:false},{status:409,echo:false}]);
  assert.equal(controls.malformed.status,422);
  if(initialCandidate!=='pre-hardening'){
    assert.equal(controls.malformed.echo,false);assert.deepEqual(controls.oversized,{status:413,echo:false});
  }
  assert.equal((await files(join(root,'packages'))).length,0);
  const response=await ctx.request.get(savedPrivateOrigin,{failOnStatusCode:false,timeout:1200}).catch(()=>null);
  assert.equal(response,null);
  if(shots) await panel.screenshot({path:join(shots,smoke?'web-after-cancel.png':'web-bound-bot-list.png')});
  assert.equal(external,0);assert.equal(privatePages,modes.length);
  publicData.push(JSON.stringify(await ctx.storageState()),await page.evaluate(()=>JSON.stringify(sessionStorage)));
  await Promise.all(responseChecks);
  assert.equal(confidential.size,1+2*modes.length,'each private page must have distinct bootstrap and tab credentials');
  assert(!publicData.some(v=>[...confidential].some(value=>v.includes(value))),'private setup material in a public browser channel');
  send({observed:[...confidential]}); // Test values only, over the private test pipe for host-log verification.
  assert.equal(opens.length,modes.length+4); // browser journeys + four non-dispatching negative controls
  const keys=initialCandidate==='pre-hardening'?['package','revision','sha256','version']:['revision','sha256'];
  assert(opens.every(x=>JSON.stringify(Object.keys(x).sort())===JSON.stringify(keys)));
  const version=browser.version();
  let restarted=false;
  if(smoke){
    await ctx.close();
    const reopened=await chromium.launchPersistentContext(profile,{channel:'chrome',...size});
    try{
      const after=JSON.stringify(await reopened.storageState())+JSON.stringify(reopened.pages().map(p=>p.url()));
      assert(![...confidential].some(v=>after.includes(v)),'private material in restored browser state');
      restarted=true;
    }finally{await reopened.close();}
  }
  console.log(JSON.stringify({browser:version,ephemeralProfileRestarted:restarted,entry:'ordinary installed Web /plugins',accountAndNetwork:'loopback synthetic only',isolatedOpener:true,journeys:outcomes,sealedSelectionControls:controls,applicationSecretOrTicketObserved:false,privateTicketsChecked:confidential.size-1,privateCookiesOrStorage:0,externalRequests:external}));
}finally{await browser.close();}
