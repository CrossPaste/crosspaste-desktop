#!/usr/bin/env node
/**
 * Generate `src/shared/app/version.generated.ts` and sync `manifest.json` version
 * from the workspace root `Cargo.toml` (`[workspace.package].version`).
 *
 * Usage:
 *   node scripts/generate-version.mjs          # write files
 *   node scripts/generate-version.mjs --check  # verify files are up-to-date
 */

import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const EXT_ROOT = path.resolve(SCRIPT_DIR, "..");
const REPO_ROOT = path.resolve(EXT_ROOT, "../..");
const CARGO_TOML_PATH = path.join(REPO_ROOT, "Cargo.toml");
const VERSION_TS_PATH = path.join(EXT_ROOT, "src/shared/app/version.generated.ts");
const MANIFEST_PATH = path.join(EXT_ROOT, "manifest.json");

function readWorkspaceVersion(cargoTomlPath) {
  const content = readFileSync(cargoTomlPath, "utf8");
  let inWorkspacePackage = false;
  for (const rawLine of content.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith("[")) {
      inWorkspacePackage = line === "[workspace.package]";
      continue;
    }
    if (!inWorkspacePackage) continue;
    const match = line.match(/^version\s*=\s*"([^"]+)"/);
    if (match) {
      const version = match[1].trim();
      if (!/^\d+\.\d+\.\d+$/.test(version)) {
        throw new Error(
          `Expected 3-part SemVer in [workspace.package].version, got "${version}"`,
        );
      }
      return version;
    }
  }
  throw new Error(`Could not find [workspace.package] version in ${cargoTomlPath}`);
}

function parseArgs(argv) {
  let check = false;
  let revision = process.env.CROSSPASTE_EXTENSION_REVISION?.trim() || "";
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--check") {
      check = true;
    } else if (arg === "--revision") {
      revision = (argv[++i] ?? "").trim();
      if (!revision) {
        throw new Error("Missing value after --revision");
      }
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (revision && !/^\d+$/.test(revision)) {
    throw new Error(`Revision must be a non-negative integer, got "${revision}"`);
  }
  return { check, revision };
}

function buildVersionTs(fullVersion) {
  return [
    "// Auto-generated from Cargo.toml ([workspace.package].version)",
    "// Do not edit manually — run `pnpm run generate:version` to regenerate",
    "",
    `export const APP_VERSION = ${JSON.stringify(fullVersion)};`,
    "",
  ].join("\n");
}

function updateManifestVersion(manifestText, fullVersion) {
  const updated = manifestText.replace(
    /("version"\s*:\s*")([^"]*)(")/,
    `$1${fullVersion}$3`,
  );
  if (!updated.includes(`"version": "${fullVersion}"`)) {
    throw new Error(`Failed to locate "version" field in ${MANIFEST_PATH}`);
  }
  return updated;
}

const { check, revision } = parseArgs(process.argv.slice(2));
const baseVersion = readWorkspaceVersion(CARGO_TOML_PATH);
const fullVersion = revision ? `${baseVersion}.${revision}` : baseVersion;

const expectedTs = buildVersionTs(fullVersion);
const currentManifest = readFileSync(MANIFEST_PATH, "utf8");
const expectedManifest = updateManifestVersion(currentManifest, fullVersion);

if (check) {
  const currentTs = readFileSync(VERSION_TS_PATH, "utf8");
  const errors = [];
  if (currentTs !== expectedTs) {
    errors.push(`${path.relative(EXT_ROOT, VERSION_TS_PATH)} is out of date`);
  }
  if (currentManifest !== expectedManifest) {
    errors.push(`${path.relative(EXT_ROOT, MANIFEST_PATH)} version does not match ${fullVersion}`);
  }
  if (errors.length > 0) {
    console.error(
      `Version check failed:\n- ${errors.join("\n- ")}\nRun \`pnpm run generate:version\` inside apps/chrome-extension.`,
    );
    process.exit(1);
  }
  console.log(`Version check passed (${fullVersion}).`);
} else {
  writeFileSync(VERSION_TS_PATH, expectedTs, "utf8");
  if (currentManifest !== expectedManifest) {
    writeFileSync(MANIFEST_PATH, expectedManifest, "utf8");
  }
  console.log(`Generated version ${fullVersion}.`);
}
