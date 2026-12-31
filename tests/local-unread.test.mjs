import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const source = readFileSync(new URL('../src/MailHistory.tsx', import.meta.url), 'utf8');
const ast = ts.createSourceFile('MailHistory.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
let readEffect;
let list;
function visit(node) {
  if (ts.isJsxElement(node) && node.openingElement.getText(ast) === '<div className="history-list" aria-label={t.title}>') list = node.getText(ast);
  if (ts.isCallExpression(node) && node.expression.getText(ast) === 'useEffect'
      && node.getText(ast).includes('invoke("mark_mail_read"')) readEffect = node.getText(ast);
  ts.forEachChild(node, visit);
}
visit(ast);
assert.ok(readEffect, 'test the actual post-render read effect');
const compiled = ts.transpileModule(readEffect, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;

function harness({ selectedMail = { id: 'in:one', unread: true }, hidden = false, fail = false, language = 'en' } = {}) {
  let cleanup;
  let dependencies;
  let nextFrame = 0;
  let rows = selectedMail ? [selectedMail, { id: 'in:other', unread: true }] : [];
  const frames = new Map();
  const listeners = new Map();
  const calls = [];
  const toasts = [];
  const context = {
    selectedMail, language,
    document: {
      visibilityState: hidden ? 'hidden' : 'visible',
      addEventListener: (name, fn) => listeners.set(name, fn),
      removeEventListener: name => listeners.delete(name),
    },
    window: {
      requestAnimationFrame: fn => { frames.set(++nextFrame, fn); return nextFrame; },
      cancelAnimationFrame: id => frames.delete(id),
    },
    useEffect: (fn, deps) => {
      if (!dependencies || deps.some((value, i) => value !== dependencies[i])) {
        cleanup?.(); cleanup = fn(); dependencies = deps;
      }
    },
    invoke: async (command, args) => { calls.push([command, args.id]); if (fail) throw new Error('DB error'); },
    setRows: fn => { rows = fn(rows); },
    notify: (message, tone) => toasts.push([message, tone]),
  };
  const render = mail => { context.selectedMail = mail; runInNewContext(compiled, context); };
  render(selectedMail);
  return {
    calls, toasts, render,
    rows: () => rows,
    paint: async () => { const batch = [...frames.values()]; frames.clear(); batch.forEach(fn => fn()); await Promise.resolve(); await Promise.resolve(); },
    visible: () => { context.document.visibilityState = 'visible'; listeners.get('visibilitychange')?.(); },
    close: () => cleanup?.(),
  };
}

test('only the displayed detail is read, after a paint, and repeated refreshes do not consume other mail', async () => {
  const app = harness();
  assert.equal(app.calls.length, 0);
  await app.paint();
  assert.equal(app.calls.length, 0);
  await app.paint();
  assert.deepEqual(app.calls, [['mark_mail_read', 'in:one']]);
  assert.equal(app.rows()[0].unread, false);
  assert.equal(app.rows()[1].unread, true);
  app.render({ id: 'in:one', unread: true });
  await app.paint();
  assert.equal(app.calls.length, 1);
});

test('closed details, hidden windows, unselected rows, and queued-to-sent background refresh never mark read', async () => {
  const closed = harness();
  await closed.paint();
  closed.close();
  await closed.paint();
  assert.equal(closed.calls.length, 0);
  const hidden = harness({ hidden: true });
  await hidden.paint(); await hidden.paint();
  assert.equal(hidden.calls.length, 0);
  hidden.visible();
  await hidden.paint(); await hidden.paint();
  assert.equal(hidden.calls.length, 1);
  for (const selectedMail of [null, { id: 'out:queued', unread: false }]) {
    const app = harness({ selectedMail });
    await app.paint(); await app.paint();
    assert.equal(app.calls.length, 0);
    if (selectedMail) {
      app.render({ id: selectedMail.id, unread: true });
      await app.paint(); await app.paint();
      assert.equal(app.calls.length, 0);
    }
  }
});

test('actual list exposes only unread messages with the unread class and accessible label', () => {
  const jsx = ts.transpileModule(list, { compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React } }).outputText;
  for (const unread of [false, true]) {
    const markup = runInNewContext(jsx, {
      React, t: { title: 'Mail', noSubject: '(No subject)', unknown: 'Unknown' }, language: 'en',
      filteredRows: [{ id: 'one', subject: 'Original title', unread, sender: 'sender@example.com' }],
      selected: null, setSelected() {}, date: () => '', shortDate: () => '', badge: () => null,
      mailSubjectDisplay: subject => ({ title: subject, tags: [], showKind: false }),
    });
    const html = renderToStaticMarkup(markup);
    assert.equal(html.includes('history-row unread'), unread);
    assert.equal(html.includes('aria-label="Unread: Original title"'), unread);
  }
});

test('failed read persistence leaves unread intact and uses localized error Toast', async () => {
  for (const language of ['en', 'zh-CN']) {
    const app = harness({ fail: true, language });
    await app.paint(); await app.paint();
    assert.equal(app.rows()[0].unread, true);
    assert.equal(app.toasts.length, 1);
    assert.equal(app.toasts[0][1], 'error');
    assert.match(app.toasts[0][0], language === 'en' ? /Could not mark as read/ : /标为已读失败/);
  }
});
