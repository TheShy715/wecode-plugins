// Operate the actual ordinary plugin ManagementList or the exact private page
// opened by its TUI/AI route. All inputs, roots, and upstreams are synthetic.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {readdir, readFile, stat} from 'node:fs/promises';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {createInterface} from 'node:readline';
const [specPath, deps, entry, mode] = process.argv.slice(2);
const {chromium, expect}=createRequire(join(deps,'package.json'))('@playwright/test');
const spec=JSON.parse(await readFile(specPath,'utf8'));
assert.equal(spec.fixture,'ordinary-selected-rebind');
const base=new URL(spec.base);
assert.equal(base.protocol,'http:');
assert.equal(base.hostname,'127.0.0.1');
const browser=await chromium.launch({channel:'chrome'});
const context=await browser.newContext({viewport:{width:1120,height:800},serviceWorkers:'block'});
const path='/api/instances/local/plugin-management/'+spec.package+'/local-setup';
const lines=createInterface({input:process.stdin})[Symbol.asyncIterator]();
const send=body=>process.stdout.write(JSON.stringify(body)+'\n');
const exchange=async body=>{
  send(body);
  const reply=await lines.next();
  assert(!reply.done,'synthetic peer did not settle');
  assert.equal(JSON.parse(reply.value).ok,true);
};
const posts=[], errors=[], foreign=[];
let privateOpens=0, sawPrivateCredential=false;
const sensitive=new Set([spec.secret]);
const publicChecks=[];
const stripLive=()=>Array.from(sensitive).filter(Boolean);
await context.route('**/*', route=>{
  const url=new URL(route.request().url());
  if(url.hostname==='127.0.0.1'||url.protocol==='file:'||url.protocol==='data:')return route.continue();
  foreign.push(url.origin);return route.abort();
});
context.on('page',page=>page.on('pageerror',error=>errors.push(String(error))));
context.on('request',req=>{
  const url=new URL(req.url());
  if(url.origin===base.origin){
    if(req.method()==='POST'&&url.pathname!=='/api/wecode/lifecycle/web'){
      posts.push({path:url.pathname,body:req.postDataJSON()});
    }
    publicChecks.push(Promise.resolve(req.url()+' '+(req.postData()||'')));
  }else if(url.hostname==='127.0.0.1'){
    if(url.pathname==='/open'&&req.method()==='POST'){
      sensitive.add(new URLSearchParams(req.postData()||'').get('t'));
    }else if(url.pathname==='/step'){
      sensitive.add(req.headers()['x-wecode-setup']);
      sawPrivateCredential ||= req.postDataJSON()?.secret===spec.secret;
    }
  }
});
context.on('response',res=>{
  const url=new URL(res.url());
  if(url.origin===base.origin&&url.pathname.startsWith('/api/')&&res.headers()['content-type']?.includes('json'))
    publicChecks.push(res.text().catch(()=>''));
  if(url.origin!==base.origin&&url.hostname==='127.0.0.1'&&url.pathname==='/open'&&res.status()===200){
    privateOpens++;
    if(res.headers()['cache-control']!=='no-store'||res.headers()['referrer-policy']!=='no-referrer')
      errors.push('private response did not forbid caching and referrers');
  }
});
async function bootstraps(){
  const store=join(spec.root,'packages');
  return (await readdir(store,{recursive:true})).filter(n=>/(^|\/)\.setup-[^/]+\.html$/.test(n)).map(n=>join(store,n));
}
try{
  let selectedPost;
  let panel;
  if(entry==='web'){
    const page=await context.newPage();
    page.setDefaultTimeout(16000);
    await page.goto(base.href);
    await page.getByRole('button',{name:'设置与扩展',exact:true}).click();
    await page.getByRole('tab',{name:'插件与工具'}).click();
    await page.getByText('官方插件 · 安装与更新',{exact:true}).click();
    await page.locator('[data-official-plugin="'+spec.package+'"]').getByText('管理连接与会话',{exact:true}).click();
    panel=page.getByRole('region',{name:'企微机器人',exact:true});
    await expect(panel.getByText('2 项 · 在线 1',{exact:true})).toBeVisible();
    if(mode==='ordinary-add'){
      selectedPost=page.waitForResponse(response=>new URL(response.url()).pathname===path&&response.request().method()==='POST');
      await panel.getByRole('button',{name:'添加连接',exact:true}).click();
    }else{
      await panel.getByRole('button',{name:'查看详情 · '+spec.label,exact:true}).click();
      const change=panel.getByRole('button',{name:'重新绑定',exact:true});
      await change.click();
      const form=panel.getByRole('form',{name:'重新绑定',exact:true});
      await expect(form.locator('strong')).toContainText(spec.label);
      await form.getByRole('button',{name:'取消',exact:true}).click();
      await expect(change).toBeFocused();
      assert.deepEqual(posts,[]);
      await change.click();
      selectedPost=page.waitForResponse(response=>new URL(response.url()).pathname===path&&response.request().method()==='POST');
      await form.getByRole('button',{name:'确认重新绑定',exact:true}).click();
      await expect(panel.getByText('请在这台电脑上新打开的私密设置页核对所选连接。',{exact:true})).toBeVisible();
    }
  }
  await expect.poll(async()=>(await bootstraps()).length,{timeout:20000}).toBe(1);
  const [file]=await bootstraps();
  assert.equal((await stat(file)).mode&0o777,0o600);
  const tab=await context.newPage();
  tab.setDefaultTimeout(16000);
  await tab.goto(pathToFileURL(file).href);
  const status=tab.getByRole('status'), finish=tab.getByRole('button',{name:'保存新凭据'});
  assert.notEqual(new URL(tab.url()).origin,base.origin);
  assert.equal(new URL(tab.url()).search+new URL(tab.url()).hash,'');
  await expect.poll(async()=>(await bootstraps()).length).toBe(0);
  if(mode==='ordinary-add'){
    await expect(tab.getByRole('heading',{name:'添加企微机器人',exact:true})).toBeVisible();
    await expect(finish).toBeHidden();
    await tab.getByRole('button',{name:'取消',exact:true}).click();
    await expect(status).toContainText('已取消');
  }else{
    await expect(tab.getByRole('heading',{name:'重新绑定 · '+spec.label,exact:true})).toBeVisible();
    await tab.getByRole('button',{name:'手动填写',exact:true}).click();
    await tab.getByLabel('Bot ID').fill(mode==='wrong-bot'?spec.sibling:spec.bot);
    await tab.getByLabel('Bot Secret').fill(spec.secret);
    await tab.getByRole('button',{name:'验证并配对',exact:true}).click();
    if(mode==='wrong-bot'){
      await expect(status).toContainText('未能验证原机器人');
      await expect(finish).toBeHidden();
      await exchange({kind:'unchanged'});
      await tab.getByRole('button',{name:'取消',exact:true}).click();
      await expect(status).toContainText('已取消');
    }else{
      const code=tab.locator('#code');
      await expect(code).toBeVisible();
      const proof=await code.textContent();
      assert.match(proof,/^\/pair [a-f0-9]{32}$/);
      sensitive.add(proof);
      if(mode==='cancel-challenge'){
        await exchange({kind:'challenge'});
        await tab.getByRole('button',{name:'取消',exact:true}).click();
        await expect(status).toContainText('已取消');
      }else{
        await exchange({kind:'pair',proof});
        if(mode==='wrong-owner'){
          await expect(status).toContainText('未能验证原机器人及原授权本人');
          await expect(finish).toBeHidden();
          await exchange({kind:'unchanged'});
          await tab.getByRole('button',{name:'取消',exact:true}).click();
          await expect(status).toContainText('已取消');
        }else{
          await expect(finish).toBeVisible();
          await expect(status).toContainText('只有选择「保存新凭据」才会替换旧凭据');
          await exchange({kind:mode==='stale'?'stale':'unchanged'});
          if(mode==='save'){
            await finish.click();
            await expect(status).toContainText('已保存同一机器人的新凭据');
          }else if(mode==='stale'){
            // A real change to the ordinary selection is allowed while the private
            // form is pending. The old action ends; no attempt to forge or refresh its grant.
            await expect(status).toContainText('设置页已关闭或过期');
            await expect(finish).toBeHidden();
          }else{
            await tab.getByRole('button',{name:'取消',exact:true}).click();
            await expect(status).toContainText('已取消');
          }
        }
      }
    }
  }
  const parentStatus=selectedPost?(await selectedPost).status():null;
  if(selectedPost){
    assert.equal(posts.length,1);
    assert.equal(posts[0].path,path);
    assert.equal(posts[0].body.sha256,spec.seal);
    assert.equal(posts[0].body.revision,spec.revision);
    if(mode==='ordinary-add')assert.equal(posts[0].body.selected_setup,undefined);
    else assert.deepEqual(posts[0].body.selected_setup,{row:spec.row,action:'replace_credentials'});
    if(mode==='save'){
      assert.equal(parentStatus,204);
      await expect(panel.getByText('已保存所选连接的新凭据。请在列表核对连接状态。',{exact:true})).toBeVisible();
      await expect(panel.getByRole('button',{name:'查看详情 · '+spec.label,exact:true})).toBeEnabled();
      await expect(panel.getByText('此连接已从列表移除。',{exact:true})).toHaveCount(0);
    }else assert(parentStatus>=400);
  }else assert.deepEqual(posts,[]);
  assert.equal(sawPrivateCredential,mode!=='ordinary-add');
  const recorded=await Promise.all(publicChecks);
  for(const value of stripLive())assert(!recorded.some(e=>e.includes(value)),'known private token leaked to ordinary browser API');
  assert.deepEqual(foreign,[]);
  assert.deepEqual(errors,[]);
  assert.equal(privateOpens,1);
  send({kind:'done',browser:browser.version(),privateOpens,parentStatus,ordinaryWrites:posts.length,foreign:foreign.length,errors:errors.length});
}finally{
  lines.return?.();
  await context.close();
  await browser.close();
}
