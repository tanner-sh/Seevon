#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, statSync, chmodSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "..");
const binariesDir = join(repoRoot, "apps", "desktop", "src-tauri", "binaries");

function hostTargetTriple() {
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const line = out.split(/\r?\n/).find((l) => l.startsWith("host:"));
  if (!line) throw new Error("Unable to determine rustc host target triple");
  return line.slice("host:".length).trim();
}

const target = process.env.TAURI_ENV_TARGET_TRIPLE || process.env.TARGET || hostTargetTriple();
const edition = (process.env.SEEVON_EDITION || "beta").toLowerCase() === "stable" ? "stable" : "beta";
const isDebug = process.env.TAURI_ENV_DEBUG === "true";
const isWindows = target.includes("windows");
const exeSuffix = isWindows ? ".exe" : "";
const profile = isDebug ? "debug" : "release";
const dest = join(binariesDir, `seevon-${target}${exeSuffix}`);

// 若 CI 已提前为当前 target 与当前 edition 构建并放置了非空 sidecar，直接复用避免重复编译
if (process.env.SEEVON_SKIP_CLI_BUILD === "1" && existsSync(dest) && statSync(dest).size > 0) {
  console.log(`[stage-cli-sidecar] Reusing prebuilt CLI sidecar (${edition}): ${dest}`);
  process.exit(0);
}

const cargoArgs = ["build", "-p", "seevon-cli", "--target", target];
if (edition === "stable") cargoArgs.push("--no-default-features");
if (!isDebug) cargoArgs.push("--release");
if (process.env.CI) cargoArgs.push("--locked");

console.log(`[stage-cli-sidecar] Building seevon-cli (${edition}, ${profile}) for ${target}...`);
execFileSync("cargo", cargoArgs, { cwd: repoRoot, stdio: "inherit" });

const built = join(repoRoot, "target", target, profile, `seevon${exeSuffix}`);
if (!existsSync(built) || statSync(built).size === 0) {
  throw new Error(`Expected built CLI binary not found or empty: ${built}`);
}

mkdirSync(binariesDir, { recursive: true });
copyFileSync(built, dest);
if (!isWindows) chmodSync(dest, 0o755);
console.log(`[stage-cli-sidecar] Staged (${edition}) ${built} -> ${dest}`);
