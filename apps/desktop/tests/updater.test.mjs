import test from "node:test";
import assert from "node:assert/strict";
import { hasPendingUpdateBadge, normalizeVersionText, updateProgressPercent } from "../src/lib/updaterState.ts";

function makeState(overrides = {}) {
  return {
    currentVersion: "0.1.12",
    platformLabel: "macOS (Apple Silicon)",
    installKind: "macos_app",
    canInstallInApp: true,
    installDisabledReason: null,
    phase: "idle",
    lastCheckedAt: null,
    release: null,
    progress: null,
    error: null,
    errorIsSilent: false,
    settings: {
      autoCheck: true,
      autoDownload: false,
      skippedVersion: null,
      customEndpoint: null,
    },
    defaultEndpoint: "https://github.com/tanner-sh/Seevon/releases/latest/download/latest.json",
    releasesPageUrl: "https://github.com/tanner-sh/Seevon/releases",
    ...overrides,
  };
}

test("normalizeVersionText 剥离前导 v/V 与多余空白", () => {
  assert.equal(normalizeVersionText("v0.1.13"), "0.1.13");
  assert.equal(normalizeVersionText(" V0.2.0 "), "0.2.0");
  assert.equal(normalizeVersionText(null), "");
});

test("hasPendingUpdateBadge 跳过当前版本时不显示徽标，就绪待重启时始终显示", () => {
  const rel = {
    version: "0.1.13",
    currentVersion: "0.1.12",
    pubDate: null,
    notes: "修复问题",
    downloadUrl: "https://example.com/a.tar.gz",
    releasePageUrl: "https://github.com/tanner-sh/Seevon/releases/tag/v0.1.13",
  };

  assert.equal(hasPendingUpdateBadge(null), false);
  assert.equal(hasPendingUpdateBadge(makeState({ phase: "upToDate" })), false);
  assert.equal(hasPendingUpdateBadge(makeState({ phase: "available", release: rel })), true);
  assert.equal(
    hasPendingUpdateBadge(
      makeState({
        phase: "available",
        release: rel,
        settings: { autoCheck: true, autoDownload: false, skippedVersion: "v0.1.13", customEndpoint: null },
      }),
    ),
    false,
  );
  assert.equal(
    hasPendingUpdateBadge(
      makeState({
        phase: "ready",
        release: rel,
        settings: { autoCheck: true, autoDownload: false, skippedVersion: "0.1.13", customEndpoint: null },
      }),
    ),
    true,
  );
});

test("updateProgressPercent 区分未知总量与已知总量并钳制在 0..100", () => {
  assert.equal(updateProgressPercent(null), null);
  assert.equal(updateProgressPercent({ downloadedBytes: 1024, totalBytes: null }), null);
  assert.equal(updateProgressPercent({ downloadedBytes: 1024, totalBytes: 0 }), null);
  assert.equal(updateProgressPercent({ downloadedBytes: 50, totalBytes: 200 }), 25);
  assert.equal(updateProgressPercent({ downloadedBytes: 300, totalBytes: 200 }), 100);
});
