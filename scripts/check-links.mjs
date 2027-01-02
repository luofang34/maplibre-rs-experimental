import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join, posix, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const MAIN_BRANCH_URL =
  /^https:\/\/github\.com\/luofang34\/maplibre-rs-experimental\/(?:blob|tree)\/main\//;
const BOOK_SOURCE = 'docs/src/';
const BOOK_CONTENTS = `${BOOK_SOURCE}SUMMARY-book.md`;
const BOOK_RFCS = `${BOOK_SOURCE}rfc/`;
const MAX_SYMLINK_HOPS = 8;

// A code fence opens inside quotes and list items too. The line that closes it holds nothing else.
const FENCE_OPENING = /^(?:[\s>]|[-*+]\s|\d+[.)]\s)*(`{3,}(?=[^`]*$)|~{3,})/;
const FENCE_CLOSING = /^[\s>]*(`{3,}|~{3,})\s*$/;

// Inline links and images, reference definitions, and the links of embedded HTML. A target in
// angle brackets may hold spaces.
const LINK_PATTERNS = [
  /\]\(\s*(?:<([^<>]*)>|([^()\s<>]+))/g,
  /^ {0,3}\[[^\]]+\]:\s*(?:<([^<>]*)>|([^\s<>]+))/g,
  /\b(?:href|src)\s*=\s*["']([^"']+)["']/g,
];

// The links of a Markdown text outside its code, with their line numbers, and the line of a code
// fence that nothing closes.
export function markdownLinks(text) {
  const links = [];
  let fence = null;
  text.split('\n').forEach((line, index) => {
    if (fence !== null) {
      if (line.match(FENCE_CLOSING)?.[1].startsWith(fence.marker)) fence = null;
      return;
    }
    const marker = line.match(FENCE_OPENING)?.[1];
    if (marker !== undefined) {
      fence = { marker, line: index + 1 };
      return;
    }
    const prose = line.replace(/`[^`]*`/g, '');
    for (const pattern of LINK_PATTERNS) {
      for (const match of prose.matchAll(pattern)) {
        links.push({ line: index + 1, url: match[1] ?? match[2] });
      }
    }
  });
  return { links, openFence: fence?.line ?? null };
}

// The repository path a link of `file` names, still percent-encoded, or null when it leads
// elsewhere or within the page.
export function linkedPath(file, url) {
  const target = url.replace(/[#?].*$/, '');
  if (MAIN_BRANCH_URL.test(target)) return target.replace(MAIN_BRANCH_URL, '');
  if (target === '' || target.startsWith('//') || /^[a-z][a-z0-9+.-]*:/i.test(target)) return null;
  return posix.join(target.startsWith('/') ? '.' : posix.dirname(file), target);
}

// `path` without its percent-encoding, or null when the encoding is not valid.
function decoded(path) {
  try {
    return posix.normalize(decodeURI(path));
  } catch {
    return null;
  }
}

// Whether `path` is tracked, or is once the symbolic links above it are followed.
export function hasTarget(path, paths, symlinks = new Map()) {
  let current = posix.normalize(path).replace(/\/$/, '');
  for (let hop = 0; hop <= MAX_SYMLINK_HOPS; hop += 1) {
    if (paths.has(current)) return true;
    const link = [...symlinks.keys()].find((name) => current.startsWith(`${name}/`));
    if (link === undefined) return false;
    current = posix.join(posix.dirname(link), symlinks.get(link), current.slice(link.length));
  }
  return false;
}

// The tracked files, the same with the directories above them, and the targets of the symbolic
// links. Git knows a link's target even where the checkout holds a plain file in its place.
function readTree(root) {
  const git = (...args) => execFileSync('git', args, { cwd: root, encoding: 'utf8' });
  const files = new Set();
  const paths = new Set(['.']);
  const symlinks = new Map();
  for (const entry of git('ls-files', '--stage', '-z').split('\0').filter(Boolean)) {
    const [, mode, blob, file] = entry.match(/^(\d+) (\w+) \d\t(.+)$/s);
    files.add(file);
    for (let path = file; path !== '.'; path = posix.dirname(path)) paths.add(path);
    if (mode === '120000') symlinks.set(file, git('cat-file', 'blob', blob).trim());
  }
  return { files, paths, symlinks };
}

// The pages of the published book: those in its table of contents, and every RFC.
function bookPages(root, files) {
  const { links } = markdownLinks(readFileSync(join(root, BOOK_CONTENTS), 'utf8'));
  const listed = links.map(({ url }) => linkedPath(BOOK_CONTENTS, url)).filter(Boolean);
  const rfcs = [...files].filter((file) => file.startsWith(BOOK_RFCS) && file.endsWith('.md'));
  return new Set([...listed.map(decoded), ...rfcs]);
}

// Whether the published book holds `path`: one of its pages, a directory with an index page, or a
// file next to the pages. The book is built from files on disk, so it follows symbolic links.
function isPublished(path, { files, symlinks, pages }) {
  if (pages.has(path) || pages.has(posix.join(path, 'index.md'))) return true;
  return path.startsWith(BOOK_SOURCE) && !path.endsWith('.md') && hasTarget(path, files, symlinks);
}

// What is wrong with the link `url` of `file` to `linked`, or null.
function linkFault(file, url, linked, tree) {
  const path = decoded(linked);
  if (path === null) return 'is not a valid URL';
  const inBook = tree.pages.has(file) && !MAIN_BRANCH_URL.test(url);
  if (inBook && url.startsWith('/')) return 'starts at the root of the website, not of the book';
  if (inBook && isPublished(path, tree)) return null;
  if (!hasTarget(path, tree.paths)) return 'has no target';
  return inBook ? 'is not in the published book' : null;
}

export function checkLinks(root) {
  const tree = readTree(root);
  tree.pages = bookPages(root, tree.files);
  const faults = [];
  let checked = 0;
  for (const file of [...tree.files].filter((name) => name.endsWith('.md')).sort()) {
    const { links, openFence } = markdownLinks(readFileSync(join(root, file), 'utf8'));
    for (const { line, url } of links) {
      const linked = linkedPath(file, url);
      if (linked === null) continue;
      checked += 1;
      const fault = linkFault(file, url, linked, tree);
      if (fault !== null) faults.push(`${file}:${line}: ${url} ${fault}`);
    }
    if (openFence !== null) faults.push(`${file}:${openFence}: nothing closes this code block`);
  }
  return { checked, faults };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { checked, faults } = checkLinks(REPO_ROOT);
  if (faults.length > 0) {
    console.error(`FAIL: ${faults.length} faults in Markdown links:\n  - ${faults.join('\n  - ')}`);
    process.exitCode = 1;
  } else {
    console.log(`PASS: all ${checked} links to files of this repository have a target.`);
  }
}
