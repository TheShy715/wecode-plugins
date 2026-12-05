// Only synthetic accounts and a temporary profile. Never open the operator's browser.
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {readdir} from 'node:fs/promises';
import {pathToFileURL} from 'node:url';
import assert from 'node:assert/strict';
const [root,host,web] = process.argv.slice(2);
const {chromium,expect} = createRequire(join(web,'package.json'))('@playwright/test');
const browser=await chromium.launch({channel:'chrome'});
try {
  const ctx=await browser.newContext();
  await ctx.route('**/*',route=>{
    const u=new URL(route.request().url());
    return u.protocol==='file:'||u.protocol==='data:'||u.hostname==='127.0.0.1'
      ?route.continue():route.abort();
  });
  const page=await ctx.newPage();await page.goto(host+'/?instance=local');
  await page.getByRole('button',{name:'设置与扩展',exact:true}).click();
  await page.getByRole('tab',{name:'插件与工具'}).click();
  await page.getByText('官方插件 · 安装与更新',{exact:true}).click();
  await page.getByText('管理连接与会话',{exact:true}).click();
  const panel=page.getByRole('region',{name:'企微机器人',exact:true});
  await panel.getByRole('button',{name:'添加连接',exact:true}).click();
  const files=async()=>(await readdir(join(root,'packages'),{recursive:true})).filter(n=>/(^|\/)\.setup-[^/]+\.html$/.test(n));
  await expect.poll(async()=>(await files()).length).toBe(1);
  const p=await ctx.newPage();await p.goto(pathToFileURL(join(root,'packages',(await files())[0])).href);
  await p.getByRole('button',{name:'手动填写'}).click();
  await p.getByLabel('Bot ID').fill('fixture.bot');
  await p.getByLabel('Bot Secret').fill('synthetic-not-a-credential');
  await p.getByRole('button',{name:'验证并配对'}).click();
  const proof=p.locator('code');await expect(proof).toBeVisible();
  const code=await proof.textContent();assert(/^\/pair [0-9a-f]{32}$/.test(code));
  process.stdout.write(JSON.stringify({pair:code})+'\n'); // anonymous pipe to synthetic owner, not a log
  await expect(p.getByRole('status')).toContainText('机器人已添加');
  await expect(panel.getByRole('button',{name:'添加连接',exact:true})).toBeEnabled({timeout:12000});
} finally {await browser.close();}
