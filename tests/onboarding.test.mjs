import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';

const source = readFileSync(new URL('../src/Onboarding.tsx', import.meta.url), 'utf8');
const output = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;
const data = new Map();
const guideModule = { exports: {} };
runInNewContext(output, {
  exports: guideModule.exports,
  require: () => ({}),
  localStorage: { getItem: key => data.get(key), setItem: (key, value) => data.set(key, value) },
});
const { firstMailCanConfirm, newGuide, readGuide, shouldOpenGuide, writeGuide } = guideModule.exports;

test('fresh profiles see onboarding and configured upgrades go straight to sessions', () => {
  assert.equal(shouldOpenGuide(null, false), true);
  assert.equal(shouldOpenGuide(null, true), false);
});

test('an active attempt can resume after settings are saved and skip or confirmation suppress auto-open', () => {
  const attempt = { mailbox: 'task@example.test', sender: 'owner@example.test', agent: 'pi', prefix: 'pi', subject: 'pi EMA first reply fixture', body: 'Read-only test' };
  const active = { ...newGuide, step: 3, mailbox: attempt.mailbox, attempt };
  writeGuide(active);
  assert.deepEqual(JSON.parse(JSON.stringify(readGuide())), active);
  assert.equal(shouldOpenGuide(readGuide(), true), true);
  writeGuide({ ...active, disposition: 'skipped' });
  assert.equal(shouldOpenGuide(readGuide(), true), false);
  assert.equal(readGuide().attempt.subject, attempt.subject);
  writeGuide({ ...active, disposition: 'completed' });
  assert.equal(shouldOpenGuide(readGuide(), false), false);
});

test('confirmation requires actual execution and SMTP acceptance of both ack and result', () => {
  const completed = { started: true, task: 'completed', ack: 'sent', result: 'sent' };
  assert.equal(firstMailCanConfirm(null), false);
  assert.equal(firstMailCanConfirm({ ...completed, started: false }), false);
  assert.equal(firstMailCanConfirm({ ...completed, task: 'failed' }), false);
  assert.equal(firstMailCanConfirm({ ...completed, task: 'interrupted' }), false);
  assert.equal(firstMailCanConfirm({ ...completed, ack: 'queued' }), false);
  assert.equal(firstMailCanConfirm({ ...completed, result: 'queued' }), false);
  assert.equal(firstMailCanConfirm({ ...completed, result: 'failed' }), false);
  assert.equal(firstMailCanConfirm(completed), true);
});
