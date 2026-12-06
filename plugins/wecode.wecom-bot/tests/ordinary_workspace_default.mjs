// Exact ordinary browser details in one isolated two-Bot profile.
import { createRequire } from 'node:module';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const [specification, deps] = process.argv.slice(2);
const { chromium, expect } = createRequire(join(deps, 'package.json'))('@playwright/test');
const spec = JSON.parse(await readFile(specification, 'utf8'));
const base = new URL(spec.base);
assert.equal(spec.fixture, 'w259-selected-workspace');
assert.equal(base.hostname, '127.0.0.1');
assert.equal(base.protocol, 'http:');
const browser = await chromium.launch({ channel: 'chrome' });
const externals = [], writes = [], errors = [];
try {
  const context = await browser.newContext({ viewport: { width: 1340, height: 890 }, serviceWorkers: 'block' });
  await context.route('**/*', route => {
    const address = new URL(route.request().url());
    if (address.origin === base.origin || address.protocol === 'data:' || address.protocol === 'blob:')
      return route.continue();
    externals.push(address.origin);
    return route.abort();
  });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  page.on('request', request => {
    if (request.method() === 'POST') {
      const url = new URL(request.url());
      if (url.pathname !== '/api/wecode/lifecycle/web') writes.push(url.pathname);
    }
  });
  page.on('pageerror', error => errors.push(String(error)));
  await page.goto(base.href);
  await page.getByRole('button', { name: '设置与扩展', exact: true }).click();
  await page.getByRole('tab', { name: '插件与工具' }).click();
  await page.getByText('官方插件 · 安装与更新', { exact: true }).click();
  await page.locator('[data-official-plugin="' + spec.package + '"]').getByText('管理连接与会话', { exact: true }).click();
  const panel = page.getByRole('region', { name: '企微机器人', exact: true });
  await expect(panel.getByText('2 项 · 在线 2', { exact: true })).toBeVisible();
  await panel.getByRole('button', { name: '查看详情 · ' + spec.label, exact: true }).click();
  const change = panel.getByRole('button', { name: '更换新会话工作区', exact: true });
  await change.click();
  const form = panel.getByRole('form', { name: '更换新会话工作区' });
  await expect(form.getByText(spec.destination, { exact: true })).toBeVisible();
  await form.getByRole('button', { name: '取消', exact: true }).click();
  await expect(change).toBeFocused();
  assert.deepEqual(writes, []);
  await change.click();
  await expect(form.getByText(spec.destination, { exact: true })).toBeVisible();
  const setup = '/api/instances/local/plugin-management/' + spec.package + '/local-setup';
  const reply = page.waitForResponse(response => new URL(response.url()).pathname === setup &&
    response.request().method() === 'POST');
  await form.getByRole('button', { name: '确认更换新会话工作区', exact: true }).click();
  const result = await reply;
  assert.equal(result.status(), 200);
  assert.deepEqual(await result.json(), {
    status: 'applied', scope: 'future_channel_conversations', workspaceRevision: 1,
  });
  await expect(panel.getByText('已保存新会话的默认工作区。', { exact: true })).toBeVisible();
  await expect(change).toHaveCount(0);
  assert.deepEqual(writes, [setup]);
  assert.deepEqual(externals, []);
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({ browser: browser.version(), cancelledWrites: 0, confirmedWrites: writes.length,
    usedVisibleDestination: true, originalSelectionFocusedAfterCancel: true, external: 0, pageErrors: 0 }));
} finally {
  await browser.close();
}
