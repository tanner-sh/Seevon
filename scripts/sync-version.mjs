#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(scriptDir, "..");

const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)$/;
const TAG_SEMVER_RE = /^v(\d+)\.(\d+)\.(\d+)$/;

function parseSemver(ver) {
  const normalized = ver.startsWith("v") ? ver.slice(1) : ver;
  const m = normalized.match(SEMVER_RE);
  if (!m) {
    throw new Error(`Invalid SemVer "${ver}" (expected X.Y.Z or vX.Y.Z)`);
  }
  return {
    raw: normalized,
    major: Number(m[1]),
    minor: Number(m[2]),
    patch: Number(m[3]),
  };
}

function compareSemver(a, b) {
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  return a.patch - b.patch;
}

function discoverNpmWorkspaces(rootPkg) {
  const patterns = Array.isArray(rootPkg.workspaces) ? rootPkg.workspaces : [];
  const relPaths = [];
  for (const pattern of patterns) {
    if (pattern.endsWith("/*")) {
      const parentRel = pattern.slice(0, -2);
      const parentAbs = join(repoRoot, parentRel);
      if (!existsSync(parentAbs)) continue;
      for (const entry of readdirSync(parentAbs, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const pkgRel = `${parentRel}/${entry.name}`;
        if (existsSync(join(repoRoot, pkgRel, "package.json"))) {
          relPaths.push(pkgRel);
        }
      }
    } else if (existsSync(join(repoRoot, pattern, "package.json"))) {
      relPaths.push(pattern);
    }
  }
  return relPaths.sort();
}

function discoverRustWorkspace(cargoToml) {
  const wsSection = cargoToml.match(/(\[workspace\][\s\S]*?)(?=\n\[|$)/);
  if (!wsSection) {
    throw new Error("Missing [workspace] section in Cargo.toml");
  }
  const membersMatch = wsSection[1].match(/members\s*=\s*\[([\s\S]*?)\]/);
  if (!membersMatch) {
    throw new Error("Missing members array in [workspace] section of Cargo.toml");
  }
  const memberDirs = [...membersMatch[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  const crateNames = new Set();
  for (const dir of memberDirs) {
    const memberTomlPath = join(repoRoot, dir, "Cargo.toml");
    const content = readFileSync(memberTomlPath, "utf8");
    const pkgSection = content.match(/(\[package\][\s\S]*?)(?=\n\[|$)/);
    if (!pkgSection) {
      throw new Error(`Missing [package] section in ${dir}/Cargo.toml`);
    }
    const nameMatch = pkgSection[1].match(/^name\s*=\s*"([^"]+)"/m);
    if (!nameMatch) {
      throw new Error(`Missing package name in ${dir}/Cargo.toml`);
    }
    crateNames.add(nameMatch[1]);
  }
  return { memberDirs, crateNames };
}

function readWorkspaceCargoVersion(cargoToml) {
  const wpSection = cargoToml.match(/(\[workspace\.package\][\s\S]*?)(?=\n\[|$)/);
  if (!wpSection) {
    throw new Error("Missing [workspace.package] section in Cargo.toml");
  }
  const verMatch = wpSection[1].match(/^version\s*=\s*"([^"]+)"/m);
  if (!verMatch) {
    throw new Error("Missing version in [workspace.package] of Cargo.toml");
  }
  return verMatch[1];
}

function verifyAll(expectedRaw) {
  const expected = parseSemver(expectedRaw).raw;
  const errors = [];

  const cargoToml = readFileSync(join(repoRoot, "Cargo.toml"), "utf8");
  const cargoVer = readWorkspaceCargoVersion(cargoToml);
  if (cargoVer !== expected) {
    errors.push(`Cargo.toml [workspace.package]: expected ${expected}, got ${cargoVer}`);
  }

  const { memberDirs, crateNames } = discoverRustWorkspace(cargoToml);
  for (const dir of memberDirs) {
    const rel = `${dir}/Cargo.toml`;
    const content = readFileSync(join(repoRoot, rel), "utf8");
    const pkgSection = content.match(/(\[package\][\s\S]*?)(?=\n\[|$)/)[1];
    const explicitVer = pkgSection.match(/^version\s*=\s*"([^"]+)"/m);
    if (explicitVer && explicitVer[1] !== expected) {
      errors.push(`${rel}: expected ${expected}, got ${explicitVer[1]}`);
    }
  }

  const cargoLock = readFileSync(join(repoRoot, "Cargo.lock"), "utf8");
  const lockBlocks = cargoLock.split("\n[[package]]\n");
  const seenCrates = new Set();
  for (let i = 1; i < lockBlocks.length; i++) {
    const block = lockBlocks[i];
    const nameMatch = block.match(/^name = "([^"]+)"$/m);
    const hasSource = /^source = /m.test(block);
    if (nameMatch && crateNames.has(nameMatch[1]) && !hasSource) {
      seenCrates.add(nameMatch[1]);
      const verMatch = block.match(/^version = "([^"]+)"$/m);
      const got = verMatch ? verMatch[1] : "unknown";
      if (got !== expected) {
        errors.push(`Cargo.lock (${nameMatch[1]}): expected ${expected}, got ${got}`);
      }
    }
  }
  for (const crateName of crateNames) {
    if (!seenCrates.has(crateName)) {
      errors.push(`Cargo.lock: missing workspace package entry for ${crateName}`);
    }
  }

  const rootPkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
  if (rootPkg.version !== expected) {
    errors.push(`package.json: expected ${expected}, got ${rootPkg.version}`);
  }

  const npmWorkspaces = discoverNpmWorkspaces(rootPkg);
  for (const wsRel of npmWorkspaces) {
    const rel = `${wsRel}/package.json`;
    const wsPkg = JSON.parse(readFileSync(join(repoRoot, rel), "utf8"));
    if (wsPkg.version !== expected) {
      errors.push(`${rel}: expected ${expected}, got ${wsPkg.version}`);
    }
  }

  const tauriConfRel = "apps/desktop/src-tauri/tauri.conf.json";
  const tauriConf = JSON.parse(readFileSync(join(repoRoot, tauriConfRel), "utf8"));
  if (tauriConf.version !== expected) {
    errors.push(`${tauriConfRel}: expected ${expected}, got ${tauriConf.version}`);
  }

  const pkgLock = JSON.parse(readFileSync(join(repoRoot, "package-lock.json"), "utf8"));
  if (pkgLock.version !== expected) {
    errors.push(`package-lock.json (root): expected ${expected}, got ${pkgLock.version}`);
  }
  for (const key of ["", ...npmWorkspaces]) {
    const entry = pkgLock.packages?.[key];
    if (!entry) {
      errors.push(`package-lock.json: missing packages["${key}"] entry`);
    } else if (entry.version !== expected) {
      errors.push(`package-lock.json (packages["${key}"]): expected ${expected}, got ${entry.version}`);
    }
  }

  if (errors.length > 0) {
    for (const err of errors) {
      console.error(`Version mismatch — ${err}`);
    }
    process.exit(1);
  }
}

function updateTopLevelJsonVersion(relPath, nextVer) {
  const absPath = join(repoRoot, relPath);
  const raw = readFileSync(absPath, "utf8");
  const updated = raw.replace(/^(\s*"version"\s*:\s*")([^"]+)(")/m, `$1${nextVer}$3`);
  if (JSON.parse(updated).version !== nextVer) {
    throw new Error(`Failed to update top-level version in ${relPath}`);
  }
  if (updated !== raw) {
    writeFileSync(absPath, updated, "utf8");
  }
}

function setAll(nextRaw) {
  const nextVer = parseSemver(nextRaw).raw;

  const cargoTomlPath = join(repoRoot, "Cargo.toml");
  const cargoToml = readFileSync(cargoTomlPath, "utf8");
  const { memberDirs, crateNames } = discoverRustWorkspace(cargoToml);

  const updatedCargoToml = cargoToml.replace(
    /(\[workspace\.package\][\s\S]*?)(?=\n\[|$)/,
    (section) => section.replace(/^(version\s*=\s*")([^"]+)(")/m, `$1${nextVer}$3`)
  );
  if (updatedCargoToml !== cargoToml) {
    writeFileSync(cargoTomlPath, updatedCargoToml, "utf8");
  }

  for (const dir of memberDirs) {
    const memberPath = join(repoRoot, dir, "Cargo.toml");
    const content = readFileSync(memberPath, "utf8");
    const updatedMember = content.replace(
      /(\[package\][\s\S]*?)(?=\n\[|$)/,
      (section) => section.replace(/^(version\s*=\s*")([^"]+)(")/m, `$1${nextVer}$3`)
    );
    if (updatedMember !== content) {
      writeFileSync(memberPath, updatedMember, "utf8");
    }
  }

  const cargoLockPath = join(repoRoot, "Cargo.lock");
  const cargoLock = readFileSync(cargoLockPath, "utf8");
  const lockBlocks = cargoLock.split("\n[[package]]\n");
  for (let i = 1; i < lockBlocks.length; i++) {
    const block = lockBlocks[i];
    const nameMatch = block.match(/^name = "([^"]+)"$/m);
    const hasSource = /^source = /m.test(block);
    if (nameMatch && crateNames.has(nameMatch[1]) && !hasSource) {
      lockBlocks[i] = block.replace(/^version = "([^"]+)"$/m, `version = "${nextVer}"`);
    }
  }
  const updatedCargoLock = lockBlocks.join("\n[[package]]\n");
  if (updatedCargoLock !== cargoLock) {
    writeFileSync(cargoLockPath, updatedCargoLock, "utf8");
  }

  const rootPkg = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
  const npmWorkspaces = discoverNpmWorkspaces(rootPkg);

  updateTopLevelJsonVersion("package.json", nextVer);
  for (const wsRel of npmWorkspaces) {
    updateTopLevelJsonVersion(`${wsRel}/package.json`, nextVer);
  }
  updateTopLevelJsonVersion("apps/desktop/src-tauri/tauri.conf.json", nextVer);

  const pkgLockPath = join(repoRoot, "package-lock.json");
  const rawPkgLock = readFileSync(pkgLockPath, "utf8");
  const pkgLock = JSON.parse(rawPkgLock);
  pkgLock.version = nextVer;
  for (const key of ["", ...npmWorkspaces]) {
    if (!pkgLock.packages?.[key]) {
      throw new Error(`Missing packages["${key}"] in package-lock.json`);
    }
    pkgLock.packages[key].version = nextVer;
  }
  const updatedPkgLock = `${JSON.stringify(pkgLock, null, 2)}\n`;
  if (updatedPkgLock !== rawPkgLock) {
    writeFileSync(pkgLockPath, updatedPkgLock, "utf8");
  }

  verifyAll(nextVer);
}

function listStableSemverTags() {
  const out = execFileSync("git", ["tag", "-l", "v*"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  const parsed = [];
  for (const line of out.split(/\r?\n/)) {
    const trimmed = line.trim();
    const m = trimmed.match(TAG_SEMVER_RE);
    if (!m) continue;
    parsed.push({
      tag: trimmed,
      raw: `${m[1]}.${m[2]}.${m[3]}`,
      major: Number(m[1]),
      minor: Number(m[2]),
      patch: Number(m[3]),
    });
  }
  parsed.sort(compareSemver);
  return parsed;
}

const [, , cmd, arg] = process.argv;

if (cmd === "current") {
  const cargoToml = readFileSync(join(repoRoot, "Cargo.toml"), "utf8");
  console.log(readWorkspaceCargoVersion(cargoToml));
} else if (cmd === "highest-tag") {
  const tags = listStableSemverTags();
  if (tags.length > 0) {
    console.log(tags[tags.length - 1].tag);
  }
} else if (cmd === "next") {
  const cargoToml = readFileSync(join(repoRoot, "Cargo.toml"), "utf8");
  const current = parseSemver(readWorkspaceCargoVersion(cargoToml));
  const tags = listStableSemverTags();
  if (tags.length === 0) {
    console.log(current.raw);
  } else {
    const highest = tags[tags.length - 1];
    if (compareSemver(current, highest) > 0) {
      console.log(current.raw);
    } else {
      console.log(`${highest.major}.${highest.minor}.${highest.patch + 1}`);
    }
  }
} else if (cmd === "verify") {
  if (!arg) {
    console.error("Usage: node scripts/sync-version.mjs verify <version-or-tag>");
    process.exit(1);
  }
  verifyAll(arg);
  console.log(`Verified all workspace manifests and lockfiles match ${parseSemver(arg).raw}`);
} else if (cmd === "set") {
  if (!arg) {
    console.error("Usage: node scripts/sync-version.mjs set <version-or-tag>");
    process.exit(1);
  }
  setAll(arg);
  console.log(`Synced all workspace manifests and lockfiles to ${parseSemver(arg).raw}`);
} else {
  console.error(
    "Usage: node scripts/sync-version.mjs <current|highest-tag|next|verify <ver>|set <ver>>"
  );
  process.exit(1);
}
