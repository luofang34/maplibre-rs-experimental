import assert from "node:assert/strict";
import test from "node:test";
import { resolveWebBuildFeatures } from "../build-flags.mjs";

test("resolveWebBuildFeatures keeps full optional features by default", () => {
    const resolved = resolveWebBuildFeatures();
    assert.deepEqual(resolved.webFeatures, [
        "renderer",
        "webgpu",
        "mlt",
        "pmtiles",
        "svg-sprites",
    ]);
    assert.deepEqual(resolved.workerFeatures, ["mlt", "pmtiles", "svg-sprites"]);
    assert.deepEqual(resolved.optional, {
        mlt: true,
        pmtiles: true,
        svgSprites: true,
    });
});

test("resolveWebBuildFeatures supports webgl, arena-telemetry, and individual feature opt-outs", () => {
    const resolved = resolveWebBuildFeatures({
        webgl: true,
        arenaTelemetry: true,
        mlt: false,
        svgSprites: false,
    });
    assert.deepEqual(resolved.webFeatures, [
        "renderer",
        "web-webgl",
        "pmtiles",
        "arena-telemetry",
    ]);
    assert.deepEqual(resolved.workerFeatures, ["pmtiles"]);
    assert.deepEqual(resolved.optional, {
        mlt: false,
        pmtiles: true,
        svgSprites: false,
    });
});

test("resolveWebBuildFeatures slim preset disables optional features unless explicitly re-enabled", () => {
    const slimAll = resolveWebBuildFeatures({ slim: true });
    assert.deepEqual(slimAll.webFeatures, ["renderer", "webgpu"]);
    assert.deepEqual(slimAll.workerFeatures, []);
    assert.deepEqual(slimAll.optional, {
        mlt: false,
        pmtiles: false,
        svgSprites: false,
    });

    const slimWithPmtiles = resolveWebBuildFeatures({ slim: true, pmtiles: true });
    assert.deepEqual(slimWithPmtiles.webFeatures, ["renderer", "webgpu", "pmtiles"]);
    assert.deepEqual(slimWithPmtiles.workerFeatures, ["pmtiles"]);
    assert.deepEqual(slimWithPmtiles.optional, {
        mlt: false,
        pmtiles: true,
        svgSprites: false,
    });
});
