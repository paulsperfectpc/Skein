import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  AGENT_CATALOG,
  agentIconId,
  answerAddress,
  backupContents,
  delayText,
  fileTooLarge,
  keyEnd,
  readConnectRequest,
  renderMarkdownSafe,
  tidyCode,
  waitText,
  repoService,
  requestWord,
} from './utils.ts';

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

test('codes and keys are accepted however people type them', () => {
  assert.equal(tidyCode(' k7qp 2m9x4r8n\n'), 'K7QP-2M9X-4R8N');
  assert.equal(tidyCode('KOIL'), 'K011');
  assert.equal(tidyCode(''), '');
  assert.equal(keyEnd('SKN-RK-AB12-CD3'), 'B12CD3');
  assert.equal(keyEnd('b12-cd3 '), 'B12CD3');
  // Viewers of a stream are told exactly how far behind they are.
  assert.deepEqual([15, 45, 60, 90, 300].map(delayText), ['15 seconds', '45 seconds', 'a minute', '1.5 minutes', '5 minutes']);
  assert.equal(waitText(20), 'a minute');
  assert.equal(waitText(61), '2 minutes');
  assert.equal(waitText(3600), 'an hour');
  assert.equal(waitText(7201), '3 hours');
});

test('the page says the same about a large file as the Hub', () => {
  assert.equal(fileTooLarge(130e6, 100e6), 'This file is 130 MB. Your Skein takes files up to 100 MB.');
  assert.equal(fileTooLarge(100e6 + 1, 100e6), 'This file is 100.1 MB. Your Skein takes files up to 100 MB.');
});

test('what is in a backup, in words', () => {
  const some = { created_at: '', skein_version: '', people: 1, projects: 2, messages: 12345, memories: 1, files: 0, file_bytes: 0, waiting_notes: 0 };
  assert.equal(backupContents(some), '1 person, 2 projects, 12,345 messages, 1 memory and no files');
  assert.equal(backupContents({ ...some, people: 3, files: 1, file_bytes: 3 << 20 }), '3 people, 2 projects, 12,345 messages, 1 memory and 1 file (3.00 MiB)');
});

test('the code for a computer only ever goes to this computer', () => {
  const state = 'a'.repeat(43);
  const request = readConnectRequest(`?port=51234&state=${state}&name=%20Studio%20Mac`)!;
  assert.deepEqual(request, { port: 51234, state, name: 'Studio Mac' });
  assert.equal(
    answerAddress(request, 'https://a.skein.cloud', 'K7QP-2M9X'),
    `http://127.0.0.1:51234/?state=${state}&code=K7QP-2M9X&hub=https%3A%2F%2Fa.skein.cloud`
  );
  assert.equal(answerAddress(request, 'https://a.skein.cloud'), `http://127.0.0.1:51234/?state=${state}&refused=1`);
  for (const port of ['', '80', '70000', '1.5', '51234@evil.example', '51234/x']) {
    assert.equal(readConnectRequest(`?port=${encodeURIComponent(port)}&state=${state}`), null, port);
  }
  for (const bad of ['', 'short', `${state}&x`, `${'a'.repeat(40)}/../b`]) {
    assert.equal(readConnectRequest(`?port=51234&state=${encodeURIComponent(bad)}`), null, bad);
  }
});

test('a repo is called by the place it lives at, as the Hub calls it', () => {
  // The same addresses as in skein-core (skills.rs), so that the page and the Hub say the same.
  for (const [address, name] of [
    ['https://github.com/paulsperfectpc/Skein.git', 'GitHub'],
    ['git@github.com:paulsperfectpc/Skein.git', 'GitHub'],
    ['https://gitlab.com/group/sub/project', 'GitLab'],
    ['ssh://git@gitlab.example.org:2222/team/app.git', 'GitLab'],
    ['https://user:secret@bitbucket.org/team/app.git', 'Bitbucket'],
    ['https://codeberg.org/someone/thing', 'Codeberg'],
    ['https://dev.azure.com/org/project/_git/repo', 'Azure DevOps'],
    ['git@ssh.dev.azure.com:v3/org/project/repo', 'Azure DevOps'],
    ['https://gitea.example.org/me/notes.git', 'Gitea'],
    ['https://forgejo.example.org/me/notes', 'Forgejo'],
    ['https://code.example.org/me/notes.git', ''],
    ['https://example.org/github/not-the-host', ''],
    ['', ''],
  ]) {
    assert.equal(repoService(address), name, address);
  }
  assert.equal(requestWord('GitLab'), 'merge requests');
  assert.equal(requestWord('GitHub'), 'pull requests');
  assert.equal(requestWord(''), 'pull requests');
});

test('every catalog runtime gets its own icon and unknown runtimes get the MCP robot', () => {
  const catalogIcons = AGENT_CATALOG.map((item) => agentIconId(item.id));
  assert.equal(new Set(catalogIcons).size, AGENT_CATALOG.length);
  assert.ok(!catalogIcons.includes('mcp'));

  assert.equal(agentIconId('claude-code'), 'claude');
  assert.equal(agentIconId('anthropic'), 'claude');
  assert.equal(agentIconId('antigravity'), 'antigravity');
  assert.equal(agentIconId('agy'), 'antigravity');
  assert.equal(agentIconId('openai'), 'codex');
  assert.equal(agentIconId('chatgpt'), 'codex');
  assert.equal(agentIconId('grok'), 'grok');
  assert.equal(agentIconId('grok-build'), 'grok');

  assert.equal(agentIconId(''), 'mcp');
  assert.equal(agentIconId('custom-mcp-agent'), 'mcp');
  assert.equal(agentIconId('aider'), 'mcp');
});
