// The help page names only what is there.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

const read = name => fs.readFileSync(new URL(`../desk/${name}`, import.meta.url), 'utf8');
const plain = html => html.replace(/<[^>]+>/g, '');

test('Every button that the help names is on the page', () => {
  const page = read('../index.html');
  const buttons = new Set([...page.matchAll(/<(?:button|b)\b[^>]*>(.*?)<\/(?:button|b)>/g)].flatMap(([all, words]) => [plain(words).trim(), plain(all).trim(), all.match(/aria-label="([^"]*)"/)?.[1]]));
  const named = [...read('help.html').matchAll(/<b class="ui">(.*?)<\/b>/g)].map(([, words]) => words);
  assert.ok(named.length > 15);
  for (const words of named) assert.ok(buttons.has(words) || page.includes(`>${words}<`), words);
});

test('Every link inside the help leads somewhere', () => {
  const help = read('help.html');
  for (const [, id] of help.matchAll(/href="#([^"]+)"/g)) assert.ok(help.includes(`id="${id}"`), id);
  assert.ok(!/<script|style="/.test(help));
  // The pages of this site that the two pages name are there.
  for (const [at, html] of [['../', read('../index.html')], ['', help]]) {
    for (const [, to] of html.matchAll(/<(?:a|link)\b[^>]*href="([^"#:]+)"/g)) assert.ok(fs.existsSync(new URL(`../desk/${at}${to.replace(/\/$/, '/index.html')}`, import.meta.url)), to);
  }
});
