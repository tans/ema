import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';

const source = readFileSync(new URL('../src/App.tsx', import.meta.url), 'utf8');
const ast = ts.createSourceFile('App.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
let save;
function visit(node) {
  if (ts.isFunctionDeclaration(node) && node.name?.text === 'save') save = node.getText(ast);
  ts.forEachChild(node, visit);
}
visit(ast);
assert.ok(save, 'test the actual settings save handler');
const handler = ts.transpileModule(save, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;

async function saveSettings({ address = '', password = '', connectionOk = true } = {}) {
  const calls = [];
  const settings = { enabled: false, mail: { address }, allowlist: [] };
  const noop = () => {};
  await runInNewContext(`${handler}\nsave()`, {
    settings, savedSettings: structuredClone(settings), mailboxReady: false, secret: password,
    setSettingsTab: noop, setSaving: noop, setNotice: noop, setMailboxReady: noop,
    setSettings: noop, setSavedSettings: noop, setSecret: noop, setLoadError: noop,
    setTestRecipient: noop, setView: noop, t: { saved: 'saved', error: 'failed' },
    validateConnection: async () => { calls.push({ command: 'check_mail' }); return connectionOk; },
    invoke: async (command, args) => { calls.push({ command, args }); return command === 'has_mail_secret'; },
  });
  return calls;
}

test('unconfigured settings save without a connection attempt or a sender prerequisite', async () => {
  const calls = await saveSettings();
  assert.deepEqual(calls.map(call => call.command), ['save_settings', 'has_mail_secret']);
  assert.equal(calls[0].args.settings.enabled, true);
});

test('connecting a mailbox passes checked credentials with settings before starting automatic receiving', async () => {
  const calls = await saveSettings({ address: 'owner@example.com', password: 'fake-password' });
  assert.deepEqual(calls.map(call => call.command), ['check_mail', 'save_settings', 'has_mail_secret']);
  assert.equal(calls[1].args.settings.enabled, true);
  assert.equal(calls[1].args.password, 'fake-password');
  assert.equal(calls[1].args.settings.allowlist.length, 0);
});

test('failed mailbox validation does not save credentials or activate changed settings', async () => {
  const calls = await saveSettings({ address: 'owner@example.com', password: 'fake-password', connectionOk: false });
  assert.deepEqual(calls.map(call => call.command), ['check_mail']);
});

test('settings and mail UI no longer refer to a receive pause switch', () => {
  const history = readFileSync(new URL('../src/MailHistory.tsx', import.meta.url), 'utf8');
  const reply = readFileSync(new URL('../src/AgentReply.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /接收邮件任务|Receive email tasks|enabledHint|checked=\{settings\.enabled\}/);
  assert.doesNotMatch(history, /启用收信|receiving is enabled/);
  assert.doesNotMatch(reply, /paused:|开启任务执行|Enable task execution/);
});
