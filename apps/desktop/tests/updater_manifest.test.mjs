import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { buildUpdaterManifest, detectPlatformKey } from "../../../scripts/generate-updater-manifest.mjs";

test("detectPlatformKey 准确区分 6 个平台并忽略 .dmg / .deb", () => {
  assert.equal(detectPlatformKey("Seevon_0.1.13_aarch64.app.tar.gz"), "darwin-aarch64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_x64.app.tar.gz"), "darwin-x86_64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_x64-setup.exe"), "windows-x86_64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_arm64-setup.exe"), "windows-aarch64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_amd64.AppImage"), "linux-x86_64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_aarch64.AppImage"), "linux-aarch64");
  assert.equal(detectPlatformKey("Seevon_0.1.13_aarch64.dmg"), null);
  assert.equal(detectPlatformKey("Seevon_0.1.13_amd64.deb"), null);
});

test("buildUpdaterManifest 生成完整 6 平台签名清单并跳过无签名文件", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "seevon-manifest-"));
  try {
    const files = [
      "Seevon_0.1.13_aarch64.app.tar.gz",
      "Seevon_0.1.13_x64.app.tar.gz",
      "Seevon_0.1.13_x64-setup.exe",
      "Seevon_0.1.13_arm64-setup.exe",
      "Seevon_0.1.13_amd64.AppImage",
      "Seevon_0.1.13_aarch64.AppImage",
    ];
    for (const f of files) {
      fs.writeFileSync(path.join(dir, f), "payload");
      fs.writeFileSync(path.join(dir, `${f}.sig`), `sig-for-${f}\n`);
    }
    // 常规安装包不含 .sig，不应污染 platforms
    fs.writeFileSync(path.join(dir, "Seevon_0.1.13_aarch64.dmg"), "dmg");
    fs.writeFileSync(path.join(dir, "Seevon_0.1.13_amd64.deb"), "deb");

    const manifest = buildUpdaterManifest({
      version: "v0.1.13",
      tag: "v0.1.13",
      repo: "tanner-sh/Seevon",
      artifactsDir: dir,
      notes: "新增应用内在线升级",
      pubDate: "2026-12-20T00:00:00Z",
    });

    assert.equal(manifest.version, "0.1.13");
    assert.equal(manifest.notes, "新增应用内在线升级");
    assert.equal(manifest.pub_date, "2026-12-20T00:00:00Z");
    assert.deepEqual(Object.keys(manifest.platforms).sort(), [
      "darwin-aarch64",
      "darwin-x86_64",
      "linux-aarch64",
      "linux-x86_64",
      "windows-aarch64",
      "windows-x86_64",
    ]);
    assert.equal(
      manifest.platforms["darwin-aarch64"].url,
      "https://github.com/tanner-sh/Seevon/releases/download/v0.1.13/Seevon_0.1.13_aarch64.app.tar.gz",
    );
    assert.equal(
      manifest.platforms["darwin-aarch64"].signature,
      "sig-for-Seevon_0.1.13_aarch64.app.tar.gz",
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
