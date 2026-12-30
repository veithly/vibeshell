#!/usr/bin/env node

// Generate the manifest consumed by the native GPUI updater. This is kept
// separate from generate-latest-json.js: that file is the Tauri release
// contract and must never accidentally advertise a Tauri installer to GPUI.
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';

const [assetsDir, version, tagName, repository] = process.argv.slice(2);

if (!assetsDir || !version || !tagName || !repository) {
  console.error(
    'Usage: node scripts/generate-gpui-latest-json.js <assets-dir> <version> <tag-name> <owner/repo>'
  );
  process.exit(1);
}

const requiredPlatforms = (process.env.REQUIRED_GPUI_UPDATER_PLATFORMS ??
  'windows-x86_64,darwin-aarch64,darwin-x86_64,linux-x86_64')
  .split(',')
  .map((value) => value.trim())
  .filter(Boolean);

function walkFiles(dir) {
  return readdirSync(dir).flatMap((entry) => {
    const fullPath = join(dir, entry);
    return statSync(fullPath).isDirectory() ? walkFiles(fullPath) : [fullPath];
  });
}

function inferPlatform(assetName) {
  const name = assetName;
  if (name === `VibeShell-GPUI-${version}-windows-x64.zip`) {
    return 'windows-x86_64';
  }
  if (name === `VibeShell-GPUI-${version}-macos-arm64.tar.gz`) {
    return 'darwin-aarch64';
  }
  if (name === `VibeShell-GPUI-${version}-macos-x64.tar.gz`) {
    return 'darwin-x86_64';
  }
  if (name === `VibeShell-GPUI-${version}-linux-x64.tar.gz`) {
    return 'linux-x86_64';
  }
  if (name === `VibeShell-GPUI-${version}-linux-arm64.tar.gz`) return 'linux-aarch64';
  if (name === `VibeShell-GPUI-${version}-windows-arm64.zip`) return 'windows-aarch64';
  return null;
}

function formatFor(platform) {
  return platform.startsWith('windows-') ? 'zip' : 'tar.gz';
}

function releaseDownloadUrl(assetName) {
  return `https://github.com/${repository}/releases/download/${tagName}/${encodeURIComponent(assetName)}`;
}

function rawSignature(path, assetName) {
  const signature = readFileSync(path, 'utf8').trim();
  const lines = signature.split(/\r?\n/);
  if (lines.length !== 4 || !lines[0].startsWith('untrusted comment:') ||
      !lines[2].startsWith('trusted comment:') || !lines[1] || !lines[3]) {
    throw new Error(`GPUI signature must be raw four-line Minisign text: ${basename(path)}`);
  }
  const files = lines[2].slice('trusted comment: '.length).split(/\s+/).filter(s => s.startsWith('file:'));
  if (files.length !== 1 || files[0] !== `file:${assetName}`) {
    throw new Error(`Minisign trusted comment must identify file:${assetName}`);
  }
  return `${signature}\n`;
}

const platforms = {};
for (const signaturePath of walkFiles(assetsDir).filter((file) => /\.(minisig|sig)$/.test(file))) {
  const assetName = basename(signaturePath).replace(/\.(minisig|sig)$/, '');
  const platform = inferPlatform(assetName);
  if (!platform) {
    continue;
  }
  const assetPath = join(dirname(signaturePath), assetName);
  if (!existsSync(assetPath)) {
    throw new Error(`Missing GPUI artifact for ${basename(signaturePath)}`);
  }
  if (platforms[platform]) {
    throw new Error(`Duplicate GPUI updater asset for ${platform}`);
  }
  platforms[platform] = {
    name: assetName,
    format: formatFor(platform),
    signature: rawSignature(signaturePath, assetName),
    url: releaseDownloadUrl(assetName),
  };
}

const missing = requiredPlatforms.filter((platform) => !platforms[platform]);
if (missing.length > 0) {
  console.error(`Missing GPUI updater signatures for: ${missing.join(', ')}`);
  process.exit(1);
}

const manifest = {
  schema: 1,
  product: 'vibeshell-gpui',
  version,
  notes: `See the GPUI release notes for ${tagName}.`,
  pub_date: new Date().toISOString(),
  platforms: Object.fromEntries(
    Object.entries(platforms).map(([platform, asset]) => [platform, asset])
  ),
};

mkdirSync(assetsDir, { recursive: true });
const output = join(assetsDir, 'gpui-latest.json');
writeFileSync(output, `${JSON.stringify(manifest, null, 2)}\n`);

console.log(`Generated native GPUI updater manifest: ${output}`);
for (const [platform, asset] of Object.entries(platforms)) {
  console.log(`  ${platform}: ${asset.name}`);
}
