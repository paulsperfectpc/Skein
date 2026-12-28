import assert from 'node:assert/strict';
import { test } from 'node:test';
import { renderMarkdownSafe } from './utils.ts';

const html = (md: string) => renderMarkdownSafe(md).replace(/\n/g, '');

test('tables, and lines that only look like one', () => {
  assert.equal(
    html('| Zone | Rows |\n|---|--:|\n| 9 | **61** |\n\nDone'),
    '<div class="table-wrap"><table class="data-table"><tr><th>Zone</th><th>Rows</th></tr>' +
      '<tr><td>9</td><td><strong>61</strong></td></tr></table></div><p>Done</p>'
  );
  assert.equal(html('a | b\nnext'), '<p>a | b</p><p>next</p>');
  assert.equal(html('either | or\n---'), '<p>either | or</p><hr />');
});

test('numbered lists keep their numbers after a gap', () => {
  assert.equal(html('1. a\n2. b\n\n3. c\n- d'), '<ol start="1"><li>a</li><li>b</li></ol><ol start="3"><li>c</li></ol><ul><li>d</li></ul>');
});

test('stars inside code stay stars', () => {
  assert.equal(html('Look in `crates/**/*.rs` *now*'), '<p>Look in <code>crates/**/*.rs</code> <em>now</em></p>');
});

test('nothing an agent writes becomes markup', () => {
  const evil = '<img src=x onerror=alert(1)>';
  for (const md of [evil, `\`${evil}\``, `- ${evil}`, `1. ${evil}`, `| ${evil} | b |\n|---|---|\n| ${evil} | b |`, `\`\`\`${evil}\n${evil}`]) {
    assert.ok(!html(md).includes('<img'), md);
  }
  assert.ok(!html('[x](javascript:alert(1))').includes('<a'));
  assert.ok(!html('[x](https://a.b/"onmouseover="alert(1))').includes('"onmouseover'));
});

test('a link to a file on the agent\'s computer shows its name only', () => {
  assert.match(renderMarkdownSafe('Made [a.txt](file:///Users/x/a.txt#L4).'), /Made <code>a\.txt<\/code>\./);
});
