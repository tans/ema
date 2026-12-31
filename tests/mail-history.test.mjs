import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

const source = readFileSync(new URL('../src/MailHistory.tsx', import.meta.url), 'utf8');
const css = readFileSync(new URL('../src/mail-history.css', import.meta.url), 'utf8');
const ast = ts.createSourceFile('MailHistory.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
let helper;
let copy;
let list;
function visit(node) {
  if (ts.isFunctionDeclaration(node) && node.name?.text === 'mailSubjectDisplay') helper = node.getText(ast).replace(/^export /, '');
  if (ts.isVariableDeclaration(node) && node.name.getText(ast) === 'copy') copy = `const ${node.getText(ast)};`;
  if (ts.isJsxElement(node) && node.openingElement.getText(ast) === '<div className="history-list" aria-label={t.title}>') list = node.getText(ast);
  ts.forEachChild(node, visit);
}
visit(ast);
const compile = text => ts.transpileModule(text, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.React },
}).outputText;

function display(subject, kind = 'hook') {
  assert.ok(helper, 'mail list needs a display-only subject parser');
  return JSON.parse(JSON.stringify(runInNewContext(compile(`${copy}\n${helper}\nmailSubjectDisplay(subject, kind)`), { subject, kind })));
}

function render(subject, kind = 'hook', language = 'zh-CN') {
  assert.ok(helper, 'mail list needs a display-only subject parser');
  assert.ok(list, 'render the actual mail list JSX');
  const markup = runInNewContext(compile(`${copy}\n${helper}\nconst t = copy[language];\n${list}`), {
    React, language, filteredRows: [{ id: 'one', subject, kind, sender: 'sender@example.com', created_at: 1 }],
    selected: null, setSelected() {}, date: () => 'Full date', shortDate: () => '03/21 14:05',
    badge: () => React.createElement('span', { className: 'mail-kind' }, 'KIND'),
  });
  return renderToStaticMarkup(markup);
}

test('extracts only consecutive leading tags, preserving ordinary title brackets', () => {
  assert.deepEqual(display(' [ema][PI][完成] 标题 [正常引用]'), {
    title: '标题 [正常引用]', tags: ['ema', 'PI', '完成'], showKind: true,
  });
  assert.equal(display('[EMA] [CODEX] [本轮结束] ema · Task').title, 'ema · Task');
  for (const subject of ['Title [reference]', 'Re: [EMA] Title', '[] Title', '[broken', '[[nested]] Title']) {
    assert.deepEqual(display(subject), { title: subject, tags: [], showKind: true });
  }
  assert.equal(display('[EMA] Title [PI]').title, 'Title [PI]');
});

test('handles empty subjects, tags only, contiguous prefixes and long multilingual tags', () => {
  for (const subject of ['', '  ', '[EMA][PI]']) assert.equal(display(subject).title, '');
  assert.equal(display('[ema][PI]Title').title, 'Title');
  const tag = '超长Long'.repeat(100);
  assert.deepEqual(display(`[${tag}]Title`).tags, [tag]);
});

test('suppresses equivalent kind badges across languages without conflating status and type', () => {
  for (const tag of ['Hook', 'HOOK']) assert.equal(display(`[EMA][${tag}] Task`).showKind, false);
  for (const tag of ['测试', 'test', '连接测试']) {
    // Connection-test status is more specific than the generic Test kind.
    assert.equal(display(`[${tag}] Title`, 'test').showKind, tag === '连接测试');
  }
  assert.equal(display('[完成] Task', 'result').showKind, true);
  assert.equal(display('[错误] Task', 'error').showKind, false);
  assert.equal(display('[Result] Task', 'result').showKind, false);
});

test('actual list JSX puts only the title on top and all metadata including time below', () => {
  const html = render('[ema][PI][完成] 标题 [引用]');
  assert.match(html, /history-row-top"><strong[^>]*>标题 \[引用\]<\/strong><\/span>/);
  const bottom = html.slice(html.indexOf('history-row-bottom'));
  for (const value of ['ema', 'PI', '完成', 'KIND', 'sender@example.com', '03/21 14:05']) assert.ok(bottom.includes(value));
  assert.match(bottom, /<time title="Full date">03\/21 14:05<\/time>/);
  assert.ok(!render('[Hook] Task').includes('KIND'));
  assert.ok(render('[PI]').includes('（无主题）'));
  assert.ok(render('', 'hook', 'en').includes('(No subject)'));
  assert.ok(render('[<script>] Safe').includes('&lt;script&gt;'));
});

test('list styles reserve time space and constrain metadata in normal and reading layouts', () => {
  assert.doesNotMatch(css, /\.reading[^{}]*time\s*\{[^}]*display:\s*none/);
  assert.match(css, /\.history-row-bottom\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto/);
  assert.match(css, /\.history-row-bottom time\s*\{[^}]*white-space:\s*nowrap/);
  assert.match(css, /\.history-row-metadata\s*\{[^}]*overflow:\s*hidden/);
  assert.match(css, /\.history-subject-tag\s*\{[^}]*text-overflow:\s*ellipsis/);
});
