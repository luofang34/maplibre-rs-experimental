import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { checkLinks, hasTarget, linkedPath, markdownLinks } from './check-links.mjs';

const MAIN = 'https://github.com/luofang34/maplibre-rs-experimental/blob/main';
const BOOK_CONTENTS = 'docs/src/SUMMARY-book.md';

// Runs `check` on a temporary repository that tracks `files` and the symbolic links `symlinks`.
// The book is empty unless `files` holds a table of contents.
function withRepository({ files, symlinks = {} }, check) {
  const root = mkdtempSync(join(tmpdir(), 'check-links-'));
  const git = (args, input) => execFileSync('git', args, { cwd: root, encoding: 'utf8', input });
  try {
    git(['init', '--quiet']);
    for (const [path, text] of Object.entries({ [BOOK_CONTENTS]: '', ...files })) {
      mkdirSync(dirname(join(root, path)), { recursive: true });
      writeFileSync(join(root, path), text);
      git(['add', '--force', path]);
    }
    for (const [path, target] of Object.entries(symlinks)) {
      const blob = git(['hash-object', '-w', '--stdin'], target).trim();
      git(['update-index', '--add', '--cacheinfo', `120000,${blob},${path}`]);
    }
    check(root);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test('finds inline, image, reference and HTML links with their lines', () => {
  const text = [
    'See [`a`](a.md "title") and ![](<b.svg>).',
    '[![badge](c.svg)](d.md)',
    '[ref]: ./e.md',
    '<img width="3" src="f.svg">',
    '[spaces](<g h.md> "title")',
    '[more]: <i j.md>',
  ].join('\n');
  assert.deepEqual(
    markdownLinks(text).links.map(({ line, url }) => `${line} ${url}`),
    ['1 a.md', '1 b.svg', '2 c.svg', '2 d.md', '3 ./e.md', '4 f.svg', '5 g h.md', '6 i j.md'],
  );
});

test('skips links in code', () => {
  const text = 'Write `[a](a.md)`.\n````md\n```\n[b](b.md)\n```\n````\n[c](c.md)';
  assert.deepEqual(markdownLinks(text), { links: [{ line: 7, url: 'c.md' }], openFence: null });
});

test('finds the end of code blocks that start in lists and quotes', () => {
  for (const start of ['- ```sh', '1. ```sh', '  * ~~~', '> ```', '> - ```', '```md\n```sh']) {
    const fence = start.includes('~') ? '~~~' : '```';
    const text = `${start}\n[a](a.md)\n  ${fence}\n[b](b.md)`;
    assert.deepEqual(
      markdownLinks(text).links.map(({ url }) => url),
      ['b.md'],
      start,
    );
  }
  assert.equal(markdownLinks('``` in a line ```\n[a](a.md)').links.length, 1);
});

test('resolves relative links from the page and main-branch links from the root', () => {
  assert.equal(linkedPath('docs/src/a.md', '../b%20c.md#part'), 'docs/b%20c.md');
  assert.equal(linkedPath('docs/src/a.md', '/README.md'), 'README.md');
  assert.equal(linkedPath('docs/src/a.md', `${MAIN}/web/lib/build.mjs#L10`), 'web/lib/build.mjs');
  for (const url of ['#part', 'https://example.com/100%', 'mailto:a@example.com']) {
    assert.equal(linkedPath('a.md', url), null);
  }
});

test('accepts files and directories, and gives up on symbolic links in a circle', () => {
  const paths = new Set(['.', 'docs', 'docs/a.md']);
  assert.ok(hasTarget('docs/', paths));
  assert.ok(hasTarget('docs/a.md', paths));
  assert.ok(!hasTarget('docs/A.md', paths));
  assert.ok(!hasTarget('../docs/a.md', paths));
  const circle = new Map([['x', 'y'], ['y', 'x']]);
  assert.ok(!hasTarget('x/a.md', paths, circle));
});

test('reports each link without a tracked target by file and line', () => {
  const files = {
    'README.md': `[a](docs/a.md)\n\n[gone](docs/gone.md) [main](${MAIN}/src/old.rs)\n`,
    'docs/a.md': `[up](../README.md) [src](${MAIN}/src) [web](https://example.com/gone)\n`,
    'src/new.rs': '',
  };
  withRepository({ files }, (root) => {
    writeFileSync(join(root, 'docs/gone.md'), 'not tracked\n');
    assert.deepEqual(checkLinks(root), {
      checked: 5,
      faults: [
        'README.md:3: docs/gone.md has no target',
        `README.md:3: ${MAIN}/src/old.rs has no target`,
      ],
    });
  });
});

test('decodes links, and reports one that cannot be decoded', () => {
  const files = { 'README.md': '[a](a%20b.md) [b](<a b.md>) [c](100%.md)\n', 'a b.md': '' };
  withRepository({ files }, (root) => {
    assert.deepEqual(checkLinks(root).faults, ['README.md:1: 100%.md is not a valid URL']);
  });
});

test('reports a code block that nothing closes', () => {
  withRepository({ files: { 'README.md': 'a\n```sh\n[gone](gone.md)\n' } }, (root) => {
    assert.deepEqual(checkLinks(root).faults, ['README.md:2: nothing closes this code block']);
  });
});

test('accepts in a page of the book only what the published book contains', () => {
  const files = {
    [BOOK_CONTENTS]: '- [Design](./dev/design.md)\n- [Guide](./guide/index.md)\n',
    'docs/src/dev/design.md': [
      '[source](../../../src/a.rs)',
      '[unlisted](./rules.md)',
      '[root](/src/a.rs)',
      '[folder](../figures/)',
      '[gone](./gone.md)',
      '[listed](../guide/index.md) [index](../guide/) ![](../figures/a.svg) [rfc](../rfc/0001.md)',
      `[on GitHub](${MAIN}/src/a.rs)`,
    ].join('\n'),
    'docs/src/dev/rules.md': '[read on GitHub only](../../../src/a.rs) [root](/src/a.rs)\n',
    'docs/src/figures/a.svg': '',
    'docs/src/guide/index.md': '',
    'docs/src/rfc/0001.md': '[source](../../../src/a.rs)\n',
    'src/a.rs': '',
  };
  const outside = 'is not in the published book';
  withRepository({ files }, (root) => {
    assert.deepEqual(checkLinks(root).faults, [
      `docs/src/dev/design.md:1: ../../../src/a.rs ${outside}`,
      `docs/src/dev/design.md:2: ./rules.md ${outside}`,
      'docs/src/dev/design.md:3: /src/a.rs starts at the root of the website, not of the book',
      `docs/src/dev/design.md:4: ../figures/ ${outside}`,
      'docs/src/dev/design.md:5: ./gone.md has no target',
      `docs/src/rfc/0001.md:1: ../../../src/a.rs ${outside}`,
    ]);
  });
});

test('follows symbolic links in the book but not in pages read on GitHub', () => {
  const files = {
    'README.md': '[rfc](rfc/0001.md)\n',
    'docs/logo/logo.svg': '',
    'docs/src/rfc/0001.md': `![](../logo/logo.svg) [on GitHub](${MAIN}/rfc/0001.md)\n`,
  };
  const symlinks = { rfc: 'docs/src/rfc', 'docs/src/logo': '../logo' };
  withRepository({ files, symlinks }, (root) => {
    assert.deepEqual(checkLinks(root).faults, [
      'README.md:1: rfc/0001.md has no target',
      `docs/src/rfc/0001.md:1: ${MAIN}/rfc/0001.md has no target`,
    ]);
  });
});
