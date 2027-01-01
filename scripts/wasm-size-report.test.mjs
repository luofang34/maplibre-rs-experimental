import assert from 'node:assert/strict';
import test from 'node:test';

import {
  diffSnapshots,
  inferUnmangledCrate,
  parseWasmSizeReport,
  stripNamesAndMeasureSections,
  withoutDisambiguators,
} from './wasm-size-report.mjs';

function makeSection(id, payload) {
  return Buffer.concat([Buffer.from([id, payload.length]), payload]);
}

function makeName(text) {
  const bytes = Buffer.from(text, 'utf8');
  return Buffer.concat([Buffer.from([bytes.length]), bytes]);
}

function buildSyntheticModule({ bodies, named = true, passiveSegment = false }) {
  const header = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
  const typeSec = makeSection(1, Buffer.from([1, 0x60, 0, 0]));
  const importSec = makeSection(
    2,
    Buffer.concat([Buffer.from([1]), makeName('m'), makeName('f'), Buffer.from([0, 0])]),
  );
  const funcSec = makeSection(3, Buffer.from([2, 0, 0]));
  const memSec = makeSection(5, Buffer.from([1, 0, 1]));
  const codeChunks = [Buffer.from([bodies.length])];
  for (const nops of bodies) {
    codeChunks.push(Buffer.from([nops + 2, 0]), Buffer.alloc(nops, 0x01), Buffer.from([0x0b]));
  }
  const codeSec = makeSection(10, Buffer.concat(codeChunks));
  const dataPayload = passiveSegment
    ? Buffer.from([1, 1, 5, 1, 2, 3, 4, 5])
    : Buffer.from([1, 0, 0x41, 0, 0x0b, 5, 1, 2, 3, 4, 5]);
  const dataSec = makeSection(11, dataPayload);
  const parts = [header, typeSec, importSec, funcSec, memSec, codeSec, dataSec];
  if (named) {
    const names = Buffer.concat([
      Buffer.from([4]),
      Buffer.from([0]),
      makeName('m::f'),
      Buffer.from([1]),
      makeName('__wbindgen_malloc'),
      Buffer.from([2]),
      makeName('core[0011aabb]::ptr::drop_glue::<maplibre[abcdef01]::Map>'),
    ]);
    // Adjust count to 3 since there are 3 named entries (import 0 + funcs 1, 2).
    names[0] = 3;
    parts.push(makeSection(0, Buffer.concat([makeName('name'), makeSection(1, names)])));
  }
  return Buffer.concat(parts);
}

test('parseWasmSizeReport attributes functions past imports, strips name section, and sums to total', () => {
  const named = buildSyntheticModule({ bodies: [10, 4], named: true });
  const unnamed = buildSyntheticModule({ bodies: [10, 4], named: false });

  const report = parseWasmSizeReport(named, { name: 'synthetic.wasm' });
  const { shipped, sections } = stripNamesAndMeasureSections(named);
  assert.deepEqual(shipped, unnamed);
  assert.equal(report.totalRawBytes, unnamed.byteLength);
  assert.equal(sections.code + sections.data + sections.other, report.totalRawBytes);
  assert.ok(report.gzipBytes > 0);
  assert.ok(report.brotliBytes > 0);

  assert.equal(report.items['__wbindgen_malloc'].bytes, 12);
  assert.equal(report.items['__wbindgen_malloc'].crate, 'wasm_bindgen');
  assert.equal(report.items['core::ptr::drop_glue::<maplibre::Map>'].bytes, 6);
  assert.equal(report.items['core::ptr::drop_glue::<maplibre::Map>'].crate, 'maplibre');
  assert.equal(report.items['(data segments)'].bytes, 5);

  const crateSum = Object.values(report.crates).reduce((a, b) => a + b, 0);
  assert.equal(crateSum, report.totalRawBytes);
  assert.equal(report.crates.wasm_bindgen, 12);
  assert.equal(report.crates.maplibre, 6);
  assert.equal(report.crates['(data segments)'], 5);
});

test('parseWasmSizeReport handles passive data segments and rejects nameless modules', () => {
  const passive = buildSyntheticModule({ bodies: [2, 2], named: true, passiveSegment: true });
  const report = parseWasmSizeReport(passive);
  assert.equal(report.items['(data segments)'].bytes, 5);

  const unnamed = buildSyntheticModule({ bodies: [2, 2], named: false });
  assert.throws(() => parseWasmSizeReport(unnamed), /no function names/);
});

test('withoutDisambiguators and inferUnmangledCrate attribute crates accurately', () => {
  assert.deepEqual(
    withoutDisambiguators('core[37ee0ce0]::ptr::drop_glue::<maplibre[b15d6d7f]::map::Map>'),
    { name: 'core::ptr::drop_glue::<maplibre::map::Map>', krate: 'maplibre' },
  );
  assert.deepEqual(withoutDisambiguators('<alloc[42d2b33b]::vec::Vec<u8>>::push'), {
    name: '<alloc::vec::Vec<u8>>::push',
    krate: 'alloc',
  });
  assert.deepEqual(withoutDisambiguators('decode::<[u8; 4], 256usize>'), {
    name: 'decode::<[u8; 4], 256usize>',
    krate: null,
  });
  assert.equal(inferUnmangledCrate('__wbg_window_123'), 'wasm_bindgen');
  assert.equal(inferUnmangledCrate('maplibre_create'), 'maplibre');
  assert.equal(inferUnmangledCrate('custom_fn'), null);
});

test('diffSnapshots computes exact byte deltas across crates and functions', () => {
  const before = parseWasmSizeReport(buildSyntheticModule({ bodies: [10, 4], named: true }), {
    name: 'before',
  });
  const after = parseWasmSizeReport(buildSyntheticModule({ bodies: [6, 4], named: true }), {
    name: 'after',
  });
  const diff = diffSnapshots(before, after);
  assert.equal(diff.totalRawDelta, -4);
  assert.equal(diff.sections.code, -4);
  assert.equal(diff.sections.data, 0);
  const wbg = diff.crates.find((c) => c.name === 'wasm_bindgen');
  assert.deepEqual(wbg, { name: 'wasm_bindgen', before: 12, after: 8, delta: -4 });
  const fnDelta = diff.functions.find((f) => f.name === '__wbindgen_malloc');
  assert.deepEqual(fnDelta, { name: '__wbindgen_malloc', before: 12, after: 8, delta: -4 });
});
