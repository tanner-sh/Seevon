#!/usr/bin/env node
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

/**
 * 识别单个构建产物对应的 Tauri v2 Updater 平台键。
 * - macOS: `darwin-aarch64` / `darwin-x86_64`（需使用 `.app.tar.gz`）
 * - Windows: `windows-x86_64` / `windows-aarch64`（NSIS `-setup.exe`）
 * - Linux: `linux-x86_64` / `linux-aarch64`（`.AppImage`；`.deb` 不参与原地更新清单）
 */
export function detectPlatformKey(fileName) {
  const lower = fileName.toLowerCase();

  if (lower.endsWith(".app.tar.gz")) {
    if (lower.includes("aarch64") || lower.includes("arm64")) return "darwin-aarch64";
    if (lower.includes("x86_64") || lower.includes("x64") || lower.includes("intel")) return "darwin-x86_64";
    return null;
  }

  if (lower.endsWith(".exe")) {
    if (lower.includes("arm64") || lower.includes("aarch64")) return "windows-aarch64";
    if (lower.includes("x64") || lower.includes("x86_64")) return "windows-x86_64";
    return null;
  }

  if (lower.endsWith(".appimage")) {
    if (lower.includes("aarch64") || lower.includes("arm64")) return "linux-aarch64";
    if (lower.includes("amd64") || lower.includes("x86_64") || lower.includes("x64")) return "linux-x86_64";
    return null;
  }

  return null;
}

export function buildUpdaterManifest({ version, tag, repo, artifactsDir, notes = "", pubDate = new Date().toISOString() }) {
  const cleanVersion = String(version).trim().replace(/^[vV]/, "");
  const releaseTag = tag ? String(tag).trim() : `v${cleanVersion}`;
  if (!cleanVersion) {
    throw new Error("Missing version");
  }
  if (!repo || !repo.includes("/")) {
    throw new Error(`Invalid GitHub repo: ${repo}`);
  }

  const entries = readdirSync(artifactsDir).sort();
  const platforms = {};

  for (const name of entries) {
    if (name.endsWith(".sig")) continue;
    const platformKey = detectPlatformKey(name);
    if (!platformKey) continue;

    const sigPath = join(artifactsDir, `${name}.sig`);
    if (!existsSync(sigPath)) continue;

    const signature = readFileSync(sigPath, "utf8").trim();
    if (!signature) {
      throw new Error(`Empty signature file: ${basename(sigPath)}`);
    }
    if (platforms[platformKey]) {
      throw new Error(`Duplicate updater artifact for platform ${platformKey}: ${name}`);
    }
    platforms[platformKey] = {
      url: `https://github.com/${repo}/releases/download/${releaseTag}/${encodeURIComponent(name)}`,
      signature,
    };
  }

  return {
    version: cleanVersion,
    notes: String(notes ?? "").trim(),
    pub_date: pubDate,
    platforms,
  };
}

function parseCliArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg.startsWith("--")) {
      const key = arg.slice(2);
      out[key] = argv[i + 1];
      i++;
    }
  }
  return out;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const args = parseCliArgs(process.argv.slice(2));
  const version = args.version || args.tag;
  const tag = args.tag || (version ? (version.startsWith("v") ? version : `v${version}`) : "");
  const repo = args.repo || process.env.GITHUB_REPOSITORY;
  const artifactsDir = args["artifacts-dir"];
  const outputPath = args.output;
  const notes = args["notes-file"] && existsSync(args["notes-file"]) ? readFileSync(args["notes-file"], "utf8") : "";

  if (!version || !repo || !artifactsDir || !outputPath) {
    console.error(
      "Usage: node scripts/generate-updater-manifest.mjs --tag vX.Y.Z --repo owner/repo --artifacts-dir <dir> --output <latest.json> [--notes-file notes.md]",
    );
    process.exit(1);
  }

  const manifest = buildUpdaterManifest({
    version,
    tag,
    repo,
    artifactsDir,
    notes,
  });

  const keys = Object.keys(manifest.platforms);
  if (keys.length === 0) {
    console.error("No signed updater artifacts (.sig) found in", artifactsDir);
    process.exit(1);
  }

  writeFileSync(outputPath, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
  console.log(`Generated updater manifest ${outputPath} for ${tag} (${keys.join(", ")})`);
}
