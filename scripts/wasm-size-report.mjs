import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { brotliCompressSync, constants as zlibConstants, gzipSync } from 'node:zlib';

const WASM_MAGIC_HEADER = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
const STD_CRATES = new Set([
  'alloc',
  'compiler_builtins',
  'core',
  'dlmalloc',
  'hashbrown',
  'std',
]);
const UTF8 = new TextDecoder('utf-8', { fatal: false });
const SNAPSHOT_FORMAT = 1;

class Reader {
  constructor(bytes, start = 0, end = bytes.length) {
    this.bytes = bytes;
    this.pos = start;
    this.end = end;
  }

  eof() {
    return this.pos >= this.end;
  }

  ensure(n) {
    if (this.pos + n > this.end) {
      throw new Error(`Unexpected EOF reading ${n} bytes at offset ${this.pos}`);
    }
  }

  readU8() {
    this.ensure(1);
    return this.bytes[this.pos++];
  }

  readBytes(n) {
    this.ensure(n);
    const slice = this.bytes.subarray(this.pos, this.pos + n);
    this.pos += n;
    return slice;
  }

  readVarU32() {
    let result = 0;
    let shift = 0;
    for (let i = 0; i < 5; i++) {
      const byte = this.readU8();
      result |= (byte & 0x7f) << shift;
      if ((byte & 0x80) === 0) {
        return result >>> 0;
      }
      shift += 7;
    }
    throw new Error(`LEB128 varuint32 overflow near offset ${this.pos}`);
  }

  skipVarLeb(maxBytes = 10) {
    for (let i = 0; i < maxBytes; i++) {
      if ((this.readU8() & 0x80) === 0) {
        return;
      }
    }
    throw new Error(`LEB128 overflow near offset ${this.pos}`);
  }

  readString() {
    const len = this.readVarU32();
    return UTF8.decode(this.readBytes(len));
  }

  skipString() {
    const len = this.readVarU32();
    this.ensure(len);
    this.pos += len;
  }

  skipLimits() {
    const flags = this.readU8();
    const isMem64 = (flags & 0x04) !== 0;
    const hasMax = (flags & 0x01) !== 0;
    const hasCustomPageSize = (flags & 0x08) !== 0;
    if (isMem64) {
      this.skipVarLeb(10);
      if (hasMax) this.skipVarLeb(10);
    } else {
      this.readVarU32();
      if (hasMax) this.readVarU32();
    }
    if (hasCustomPageSize) {
      this.readVarU32();
    }
  }

  skipRefType() {
    const b = this.readU8();
    if (b === 0x63 || b === 0x64) {
      this.skipVarLeb(5);
    }
  }

  skipValType() {
    const b = this.readU8();
    if (b === 0x63 || b === 0x64) {
      this.skipVarLeb(5);
    }
  }

  skipInitExpr() {
    for (;;) {
      const op = this.readU8();
      if (op === 0x0b) return;
      if (op === 0x41 || op === 0xd0) {
        this.skipVarLeb(5);
      } else if (op === 0x42) {
        this.skipVarLeb(10);
      } else if (op === 0x43) {
        this.ensure(4);
        this.pos += 4;
      } else if (op === 0x44) {
        this.ensure(8);
        this.pos += 8;
      } else if (op === 0x23 || op === 0xd2) {
        this.readVarU32();
      } else if (
        op === 0x6a ||
        op === 0x6b ||
        op === 0x6c ||
        op === 0x7c ||
        op === 0x7d ||
        op === 0x7e
      ) {
        continue;
      } else if (op === 0xfd) {
        const subop = this.readVarU32();
        if (subop === 12) {
          this.ensure(16);
          this.pos += 16;
        } else {
          throw new Error(
            `Unsupported SIMD init-expr subopcode ${subop} at offset ${this.pos - 1}`,
          );
        }
      } else {
        throw new Error(
          `Unsupported init-expr opcode 0x${op.toString(16)} at offset ${this.pos - 1}`,
        );
      }
    }
  }
}

function assertHeader(bytes) {
  if (bytes.length < 8 || !Buffer.from(bytes.subarray(0, 8)).equals(WASM_MAGIC_HEADER)) {
    throw new Error('Invalid WebAssembly binary header (expected \\0asm\\x01\\0\\0\\0)');
  }
}

function isIdentChar(ch) {
  const code = ch.charCodeAt(0);
  return (
    (code >= 0x30 && code <= 0x39) ||
    (code >= 0x41 && code <= 0x5a) ||
    (code >= 0x61 && code <= 0x7a) ||
    code === 0x5f
  );
}

function isHexString(s) {
  if (!s.length) return false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    const isHex =
      (c >= 0x30 && c <= 0x39) ||
      (c >= 0x41 && c <= 0x46) ||
      (c >= 0x61 && c <= 0x66);
    if (!isHex) return false;
  }
  return true;
}

export function inferUnmangledCrate(name) {
  if (name.startsWith('__wbindgen') || name.startsWith('__wbg_')) {
    return 'wasm_bindgen';
  }
  if (name.startsWith('maplibre_')) {
    return 'maplibre';
  }
  return null;
}

export function withoutDisambiguators(name) {
  let out = '';
  const crates = [];
  let rest = name;

  while (true) {
    const open = rest.indexOf('[');
    if (open === -1) break;
    const close = rest.indexOf(']', open + 1);
    const hash = close === -1 ? null : rest.slice(open + 1, close);
    let identStart = open;
    while (identStart > 0 && isIdentChar(rest[identStart - 1])) {
      identStart--;
    }
    if (hash !== null && isHexString(hash) && identStart < open) {
      crates.push(rest.slice(identStart, open));
      out += rest.slice(0, open);
      rest = rest.slice(close + 1);
    } else {
      out += rest.slice(0, open + 1);
      rest = rest.slice(open + 1);
    }
  }
  out += rest;
  const krate =
    crates.find((c) => !STD_CRATES.has(c)) ?? crates[0] ?? inferUnmangledCrate(out);
  return { name: out, krate: krate ?? null };
}

function parseNameSection(bytes, start, end, names) {
  const reader = new Reader(bytes, start, end);
  while (!reader.eof()) {
    const subId = reader.readU8();
    const subSize = reader.readVarU32();
    const subEnd = reader.pos + subSize;
    if (subEnd > end) {
      throw new Error(`Name subsection ${subId} extends past section end`);
    }
    if (subId === 1) {
      const sub = new Reader(bytes, reader.pos, subEnd);
      const count = sub.readVarU32();
      for (let i = 0; i < count; i++) {
        const index = sub.readVarU32();
        const fnName = sub.readString();
        names.set(index, fnName);
      }
    }
    reader.pos = subEnd;
  }
}

function parseImportSection(bytes, start, end) {
  const reader = new Reader(bytes, start, end);
  const count = reader.readVarU32();
  let importedFunctions = 0;
  for (let i = 0; i < count; i++) {
    reader.skipString();
    reader.skipString();
    const kind = reader.readU8();
    if (kind === 0x00) {
      reader.readVarU32();
      importedFunctions++;
    } else if (kind === 0x01) {
      reader.skipRefType();
      reader.skipLimits();
    } else if (kind === 0x02) {
      reader.skipLimits();
    } else if (kind === 0x03) {
      reader.skipValType();
      reader.readU8();
    } else if (kind === 0x04) {
      reader.readU8();
      reader.readVarU32();
    } else {
      throw new Error(`Unknown import kind 0x${kind.toString(16)} at offset ${reader.pos - 1}`);
    }
  }
  return importedFunctions;
}

function parseCodeSection(bytes, start, end, importedFunctions) {
  const reader = new Reader(bytes, start, end);
  const count = reader.readVarU32();
  const bodies = [];
  for (let i = 0; i < count; i++) {
    const bodySize = reader.readVarU32();
    reader.ensure(bodySize);
    bodies.push({ index: importedFunctions + i, bytes: bodySize });
    reader.pos += bodySize;
  }
  return bodies;
}

function parseDataSection(bytes, start, end) {
  const reader = new Reader(bytes, start, end);
  const count = reader.readVarU32();
  let dataBytes = 0;
  for (let i = 0; i < count; i++) {
    const flags = reader.readVarU32();
    if (flags === 0) {
      reader.skipInitExpr();
    } else if (flags === 1) {
      // Passive segment has no offset expression.
    } else if (flags === 2) {
      reader.readVarU32();
      reader.skipInitExpr();
    } else {
      throw new Error(`Unsupported data segment flags ${flags} at offset ${reader.pos - 1}`);
    }
    const segLen = reader.readVarU32();
    reader.ensure(segLen);
    dataBytes += segLen;
    reader.pos += segLen;
  }
  return dataBytes;
}

export function stripNamesAndMeasureSections(input) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  assertHeader(bytes);
  const reader = new Reader(bytes, 8, bytes.length);
  const keptChunks = [bytes.subarray(0, 8)];
  const sections = { code: 0, data: 0, other: 8 };

  while (!reader.eof()) {
    const start = reader.pos;
    const id = reader.readU8();
    const size = reader.readVarU32();
    const payloadStart = reader.pos;
    const payloadEnd = payloadStart + size;
    if (payloadEnd > bytes.length) {
      throw new Error(`Section ${id} at offset ${start} extends past EOF`);
    }
    let isNameSection = false;
    if (id === 0) {
      const nameReader = new Reader(bytes, payloadStart, payloadEnd);
      isNameSection = nameReader.readString() === 'name';
    }
    if (!isNameSection) {
      const slice = bytes.subarray(start, payloadEnd);
      keptChunks.push(slice);
      if (id === 10) sections.code += slice.length;
      else if (id === 11) sections.data += slice.length;
      else sections.other += slice.length;
    }
    reader.pos = payloadEnd;
  }

  return { shipped: Buffer.concat(keptChunks), sections };
}

export function parseWasmSizeReport(input, { name = 'module.wasm' } = {}) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  assertHeader(bytes);

  const { shipped, sections } = stripNamesAndMeasureSections(bytes);
  const gzipBytes = gzipSync(shipped, { level: 9 }).byteLength;
  const brotliBytes = brotliCompressSync(shipped, {
    params: {
      [zlibConstants.BROTLI_PARAM_QUALITY]: 11,
      [zlibConstants.BROTLI_PARAM_LGWIN]: 24,
    },
  }).byteLength;

  const reader = new Reader(bytes, 8, bytes.length);
  let importedFunctions = 0;
  let bodies = [];
  const names = new Map();
  const items = new Map();

  const addItem = (itemName, krate, itemBytes) => {
    const existing = items.get(itemName);
    if (existing) {
      existing.bytes += itemBytes;
      if (krate !== null) existing.crate = krate;
    } else {
      items.set(itemName, { bytes: itemBytes, crate: krate });
    }
  };

  while (!reader.eof()) {
    const start = reader.pos;
    const id = reader.readU8();
    const size = reader.readVarU32();
    const payloadStart = reader.pos;
    const payloadEnd = payloadStart + size;
    if (payloadEnd > bytes.length) {
      throw new Error(`Section ${id} at offset ${start} extends past EOF`);
    }

    if (id === 0) {
      const secReader = new Reader(bytes, payloadStart, payloadEnd);
      const secName = secReader.readString();
      if (secName === 'name') {
        parseNameSection(bytes, secReader.pos, payloadEnd, names);
      } else {
        addItem(`(custom section ${secName})`, null, payloadEnd - start);
      }
    } else if (id === 2) {
      importedFunctions = parseImportSection(bytes, payloadStart, payloadEnd);
    } else if (id === 10) {
      bodies = parseCodeSection(bytes, payloadStart, payloadEnd, importedFunctions);
    } else if (id === 11) {
      const dataBytes = parseDataSection(bytes, payloadStart, payloadEnd);
      if (dataBytes > 0) {
        addItem('(data segments)', null, dataBytes);
      }
    }
    reader.pos = payloadEnd;
  }

  if (bodies.length > 0 && names.size === 0) {
    throw new Error(
      'no function names found in WASM name section; rebuild with --keep-names-dir (wasm-opt -g)',
    );
  }

  for (const body of bodies) {
    const rawName = names.get(body.index);
    if (rawName !== undefined) {
      const stripped = withoutDisambiguators(rawName);
      addItem(stripped.name, stripped.krate ?? '(other functions)', body.bytes);
    } else {
      addItem('(unnamed functions)', null, body.bytes);
    }
  }

  let counted = 0;
  for (const item of items.values()) {
    counted += item.bytes;
  }
  const otherBytes = Math.max(0, shipped.byteLength - counted);
  if (otherBytes > 0) {
    addItem('(other sections)', null, otherBytes);
  }

  const cratesObj = {};
  const crateTotals = new Map();
  const itemsObj = {};
  for (const [itemName, item] of [...items.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
    itemsObj[itemName] = { bytes: item.bytes, crate: item.crate };
    const group = item.crate ?? itemName;
    crateTotals.set(group, (crateTotals.get(group) ?? 0) + item.bytes);
  }
  for (const [krate, total] of [...crateTotals.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
    cratesObj[krate] = total;
  }

  return {
    format: SNAPSHOT_FORMAT,
    kind: 'wasm',
    name,
    totalRawBytes: shipped.byteLength,
    gzipBytes,
    brotliBytes,
    sections,
    crates: cratesObj,
    items: itemsObj,
  };
}

function diffMaps(before, after) {
  const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
  const entries = [];
  for (const key of keys) {
    const prev = before[key] ?? 0;
    const next = after[key] ?? 0;
    const delta = next - prev;
    if (delta !== 0) {
      entries.push({ name: key, before: prev, after: next, delta });
    }
  }
  entries.sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta) || a.name.localeCompare(b.name));
  return entries;
}

export function diffSnapshots(before, after) {
  const beforeFns = {};
  const afterFns = {};
  for (const [name, item] of Object.entries(before.items ?? {})) {
    if (item.crate !== null) beforeFns[name] = item.bytes;
  }
  for (const [name, item] of Object.entries(after.items ?? {})) {
    if (item.crate !== null) afterFns[name] = item.bytes;
  }
  return {
    beforeName: before.name,
    afterName: after.name,
    totalRawDelta: after.totalRawBytes - before.totalRawBytes,
    totalRawBefore: before.totalRawBytes,
    totalRawAfter: after.totalRawBytes,
    gzipDelta: after.gzipBytes - before.gzipBytes,
    gzipBefore: before.gzipBytes,
    gzipAfter: after.gzipBytes,
    brotliDelta: after.brotliBytes - before.brotliBytes,
    brotliBefore: before.brotliBytes,
    brotliAfter: after.brotliBytes,
    sections: {
      code: (after.sections?.code ?? 0) - (before.sections?.code ?? 0),
      data: (after.sections?.data ?? 0) - (before.sections?.data ?? 0),
      other: (after.sections?.other ?? 0) - (before.sections?.other ?? 0),
    },
    crates: diffMaps(before.crates ?? {}, after.crates ?? {}),
    functions: diffMaps(beforeFns, afterFns),
  };
}

function fmtKiB(bytes) {
  return `${(bytes / 1024).toFixed(1)} KiB`;
}

function fmtSigned(bytes) {
  const sign = bytes >= 0 ? '+' : '';
  return `${sign}${bytes} B (${sign}${(bytes / 1024).toFixed(1)} KiB)`;
}

export function formatReport(report, { topCrates = 25, topFunctions = 30 } = {}) {
  const lines = [
    `WASM size profile: ${report.name}`,
    `  Raw (stripped): ${report.totalRawBytes} B (${fmtKiB(report.totalRawBytes)})`,
    `  Gzip-9:         ${report.gzipBytes} B (${fmtKiB(report.gzipBytes)})`,
    `  Brotli-11:      ${report.brotliBytes} B (${fmtKiB(report.brotliBytes)})`,
    `  Sections:       code=${report.sections.code} B (${fmtKiB(report.sections.code)}) | data=${report.sections.data} B (${fmtKiB(report.sections.data)}) | other=${report.sections.other} B (${fmtKiB(report.sections.other)})`,
    '',
    `Top ${topCrates} crates / groups:`,
  ];

  const sortedCrates = Object.entries(report.crates).sort((a, b) => b[1] - a[1]);
  for (const [krate, bytes] of sortedCrates.slice(0, topCrates)) {
    const pct = report.totalRawBytes > 0 ? ((bytes / report.totalRawBytes) * 100).toFixed(1) : '0.0';
    lines.push(`  ${bytes.toString().padStart(9)} B  ${pct.padStart(5)}%  ${krate}`);
  }

  lines.push('', `Top ${topFunctions} functions:`);
  const sortedFns = Object.entries(report.items)
    .filter(([, item]) => item.crate !== null)
    .sort((a, b) => b[1].bytes - a[1].bytes);
  for (const [fnName, item] of sortedFns.slice(0, topFunctions)) {
    lines.push(`  ${item.bytes.toString().padStart(9)} B  [${item.crate}] ${fnName}`);
  }

  return `${lines.join('\n')}\n`;
}

export function formatDiff(diff, { topCrates = 20, topFunctions = 20 } = {}) {
  const lines = [
    `WASM diff: ${diff.beforeName} -> ${diff.afterName}`,
    `  Raw:       ${diff.totalRawBefore} -> ${diff.totalRawAfter} B (${fmtSigned(diff.totalRawDelta)})`,
    `  Gzip-9:    ${diff.gzipBefore} -> ${diff.gzipAfter} B (${fmtSigned(diff.gzipDelta)})`,
    `  Brotli-11: ${diff.brotliBefore} -> ${diff.brotliAfter} B (${fmtSigned(diff.brotliDelta)})`,
    `  Sections:  code=${fmtSigned(diff.sections.code)} | data=${fmtSigned(diff.sections.data)} | other=${fmtSigned(diff.sections.other)}`,
    '',
    `Top ${topCrates} crate deltas:`,
  ];
  for (const entry of diff.crates.slice(0, topCrates)) {
    lines.push(`  ${fmtSigned(entry.delta).padStart(24)}  ${entry.name}`);
  }
  lines.push('', `Top ${topFunctions} function deltas:`);
  for (const entry of diff.functions.slice(0, topFunctions)) {
    lines.push(`  ${fmtSigned(entry.delta).padStart(24)}  ${entry.name}`);
  }
  return `${lines.join('\n')}\n`;
}

function parseCliArgs(argv) {
  const opts = {
    wasmPath: null,
    name: null,
    topCrates: 25,
    topFunctions: 30,
    writeSnapshot: null,
    diffPath: null,
    json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--name') opts.name = argv[++i] ?? null;
    else if (arg === '--top-crates') opts.topCrates = Number(argv[++i]);
    else if (arg === '--top-functions') opts.topFunctions = Number(argv[++i]);
    else if (arg === '--write-snapshot') opts.writeSnapshot = resolve(argv[++i] ?? '');
    else if (arg === '--diff') opts.diffPath = resolve(argv[++i] ?? '');
    else if (arg === '--json') opts.json = true;
    else if (!arg.startsWith('--') && opts.wasmPath === null) opts.wasmPath = resolve(arg);
    else throw new Error(`Unknown CLI argument: ${arg}`);
  }
  if (!opts.wasmPath) {
    throw new Error(
      'Usage: node scripts/wasm-size-report.mjs <file.wasm> [--name <label>] [--top-crates N] [--top-functions N] [--write-snapshot <out.json>] [--diff <base.json>] [--json]',
    );
  }
  return opts;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const opts = parseCliArgs(process.argv.slice(2));
  const bytes = readFileSync(opts.wasmPath);
  const report = parseWasmSizeReport(bytes, { name: opts.name ?? opts.wasmPath });
  if (opts.writeSnapshot) {
    writeFileSync(opts.writeSnapshot, `${JSON.stringify(report, null, 2)}\n`);
  }
  if (opts.diffPath) {
    const baseline = JSON.parse(readFileSync(opts.diffPath, 'utf8'));
    const diff = diffSnapshots(baseline, report);
    if (opts.json) {
      process.stdout.write(`${JSON.stringify(diff, null, 2)}\n`);
    } else {
      process.stdout.write(
        formatDiff(diff, { topCrates: opts.topCrates, topFunctions: opts.topFunctions }),
      );
    }
  } else if (opts.json) {
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  } else {
    process.stdout.write(
      formatReport(report, { topCrates: opts.topCrates, topFunctions: opts.topFunctions }),
    );
  }
}
