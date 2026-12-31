#!/usr/bin/env node
/**
 * 生成与 Tauri updater 契约兼容的 `latest.json` 并用 minisign 逐包签名。
 *
 * 用法：
 *   TAURI_SIGNING_PRIVATE_KEY=<base64> \
 *   node scripts/packaging/release-manifest.mjs \
 *     --version 1.0.0-gpui.1 \
 *     --url-prefix https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/download/v1.0.0-gpui.1 \
 *     --out-dir dist \
 *     --artifact windows-x86_64=dist/Watt.Toolkit_1.0.0-gpui.1_x64-setup.exe \
 *     --artifact darwin-aarch64=dist/Watt.Toolkit_1.0.0-gpui.1_aarch64_app.tar.gz
 *
 * 说明：
 * - 私钥来自 CI Secrets `TAURI_SIGNING_PRIVATE_KEY`（与历史 Tauri 0.6.0 的 pubkey /
 *   `watt_service::update::verify::UPDATE_PUBKEY` 对应），
 *   这样 Tauri 0.6.0 存量客户端与 GPUI 新客户端都能验签通过。
 * - 每个平台同时写 `{target}` 与 `{target}-{bundle}` 两个键：前者供 Tauri 0.6.0
 *   使用，后者供 GPUI updater 按 bundle 优先匹配；两者指向同一产物与签名。
 * - 签名 trusted comment 携带 `timestamp:...\tfile:...\tversion:...`，与 Tauri CLI
 *   格式一致（GPUI 会核对 version 字段，防止清单与安装包错配）。
 */

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';

const argv = process.argv.slice(2);

function arg(name, fallback = undefined) {
  const idx = argv.indexOf(`--${name}`);
  if (idx === -1) return fallback;
  const value = argv[idx + 1];
  if (!value || value.startsWith('--')) {
    throw new Error(`--${name} 缺少取值`);
  }
  return value;
}

function argAll(name) {
  const values = [];
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === `--${name}`) {
      const value = argv[i + 1];
      if (!value || value.startsWith('--')) throw new Error(`--${name} 缺少取值`);
      values.push(value);
    }
  }
  return values;
}

const version = arg('version');
const urlPrefix = arg('url-prefix');
const outDir = resolve(arg('out-dir', 'dist'));
const notes = arg('notes', `## Watt Toolkit v${version}`);
const artifacts = argAll('artifact');
const minisign = process.env.MINISIGN || 'minisign';
const keyB64 = process.env.TAURI_SIGNING_PRIVATE_KEY;

if (!version || !/^\d+\.\d+\.\d+/.test(version)) {
  throw new Error('必须提供合法 semver 的 --version');
}
if (!urlPrefix) throw new Error('必须提供 --url-prefix');
if (!artifacts.length) throw new Error('至少需要一个 --artifact <target>=<path>');
if (!keyB64) throw new Error('缺少 TAURI_SIGNING_PRIVATE_KEY（base64 编码的 minisign 私钥）');

const BUNDLE_BY_TARGET = {
  'windows-x86_64': 'nsis',
  'windows-aarch64': 'nsis',
  'darwin-x86_64': 'app',
  'darwin-aarch64': 'app',
};

const tmp = mkdtempSync(join(tmpdir(), 'watt-release-manifest-'));
try {
  const keyFile = join(tmp, 'watt.key');
  const keyText = Buffer.from(keyB64.trim(), 'base64').toString('utf8');
  if (!keyText.includes('secret key')) {
    throw new Error('TAURI_SIGNING_PRIVATE_KEY 解码后不是 minisign 私钥');
  }
  writeFileSync(keyFile, keyText, { mode: 0o600 });

  const timestamp = Math.floor(Date.now() / 1000);
  const platforms = {};

  for (const spec of artifacts) {
    const eq = spec.indexOf('=');
    if (eq <= 0) throw new Error(`--artifact 格式错误: ${spec}`);
    const target = spec.slice(0, eq);
    const filePath = resolve(spec.slice(eq + 1));
    if (!existsSync(filePath)) throw new Error(`产物不存在: ${filePath}`);
    const bundle = BUNDLE_BY_TARGET[target];
    if (!bundle) throw new Error(`未知平台 target: ${target}`);

    const file = basename(filePath);
    const trusted = `timestamp:${timestamp}\tfile:${file}\tversion:${version}`;
    const sigPath = `${filePath}.sig`;
    // minisign CLI 默认输出 `<file>.minisig`，这里显式 `-x` 固定为 `<file>.sig`；
    // `-W` 要求私钥未加密：CI 无交互终端，加密私钥会卡在口令输入，让它快速失败。
    execFileSync(minisign, ['-Sm', filePath, '-x', sigPath, '-s', keyFile, '-W', '-t', trusted], {
      stdio: 'inherit',
    });
    if (!existsSync(sigPath)) throw new Error(`minisign 未生成签名: ${sigPath}`);
    const signature = readFileSync(sigPath, 'utf8').trim();
    const entry = {
      signature: Buffer.from(signature, 'utf8').toString('base64'),
      url: `${urlPrefix.replace(/\/$/, '')}/${encodeURIComponent(file)}`,
    };
    platforms[target] = entry;
    platforms[`${target}-${bundle}`] = entry;
    console.log(`已签名: ${target} -> ${file}`);
  }

  const manifest = {
    version,
    notes,
    pub_date: new Date().toISOString(),
    platforms,
  };
  mkdirSync(outDir, { recursive: true });
  const outFile = join(outDir, 'latest.json');
  writeFileSync(outFile, `${JSON.stringify(manifest, null, 2)}\n`, 'utf8');
  console.log(`已生成: ${outFile}`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
