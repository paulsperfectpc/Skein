#!/usr/bin/env node
// Downloads the release binary for this package's version once, checks it, and runs it.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const { version } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const windows = process.platform === 'win32';
const os = { win32: 'windows', darwin: 'macos', linux: 'linux' }[process.platform];
// Windows on ARM runs the x64 build.
const arch = windows ? 'x64' : { x64: 'x64', arm64: 'arm64' }[process.arch];
const home = join(process.env.SKEIN_HOME || join(homedir(), '.skein'), 'bin');
const binary = join(home, version, windows ? 'skein.exe' : 'skein');

async function install() {
  if (!os || !arch) throw new Error(`no prebuilt binary for ${process.platform} ${process.arch}`);
  const asset = `skein-${os}-${arch}.${windows ? 'zip' : 'tar.gz'}`;
  const base =
    process.env.SKEIN_DOWNLOAD_URL ||
    `https://github.com/paulsperfectpc/Skein/releases/download/v${version}`;
  if (!base.startsWith('https://')) throw new Error('SKEIN_DOWNLOAD_URL must start with https://');
  const get = async (name) => {
    const res = await fetch(`${base}/${name}`);
    if (!res.ok) throw new Error(`could not download ${base}/${name} (HTTP ${res.status})`);
    return Buffer.from(await res.arrayBuffer());
  };
  console.error(`Downloading ${asset} (v${version})`);
  const [archive, sums] = await Promise.all([get(asset), get('SHA256SUMS.txt')]);
  const want = sums
    .toString()
    .split('\n')
    .map((line) => line.trim().split(/\s+\*?/))
    .find(([, name]) => name === asset)?.[0];
  if (createHash('sha256').update(archive).digest('hex') !== want) {
    throw new Error(`checksum mismatch for ${asset}; nothing was installed`);
  }

  mkdirSync(home, { recursive: true });
  const tmp = mkdtempSync(join(home, 'tmp-'));
  try {
    writeFileSync(join(tmp, asset), archive);
    // Windows ships a tar that reads zip files; the one from Git for Windows does not.
    const tar = windows ? join(process.env.SystemRoot, 'System32', 'tar.exe') : 'tar';
    const out = spawnSync(tar, ['-xf', asset], { cwd: tmp, stdio: 'inherit' });
    if (out.status !== 0) throw new Error(`could not unpack ${asset}`);
    rmSync(join(tmp, asset));
    if (!existsSync(binary)) renameSync(tmp, join(home, version));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

try {
  if (!existsSync(binary)) await install();
  const run = spawnSync(binary, process.argv.slice(2), { stdio: 'inherit' });
  if (run.error) throw run.error;
  process.exitCode = run.status ?? 1;
} catch (err) {
  console.error(`skein: ${err.message}`);
  process.exitCode = 1;
}
