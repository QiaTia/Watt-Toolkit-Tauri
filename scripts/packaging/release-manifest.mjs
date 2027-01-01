#!/usr/bin/env node
/**
 * 生成与 Tauri updater 契约兼容的 `latest.json`，并用 minisign 逐包签名。
 *
 * 用法：
 *   TAURI_SIGNING_PRIVATE_KEY=<base64> \
 *   node scripts/packaging/release-manifest.mjs \
 *     --version 1.0.0-gpui.1 \
 *     --url-prefix https://github.com/QiaTia/Watt-Toolkit-Tauri/releases/download/v1.0.0-gpui.1 \
 *     --notes-file scripts/packaging/release-notes.md \
 *     --out-dir dist \
 *     --artifact windows-x86_64=dist/Watt.Toolkit_1.0.0-gpui.1_x64-setup.exe \
 *     --artifact windows-aarch64=dist/Watt.Toolkit_1.0.0-gpui.1_arm64-setup.exe \
 *     --artifact darwin-x86_64=dist/Watt.Toolkit_1.0.0-gpui.1_x64_app.tar.gz \
 *     --artifact darwin-aarch64=dist/Watt.Toolkit_1.0.0-gpui.1_aarch64_app.tar.gz
 *
 * 说明：
 * - 私钥来自 CI Secrets `TAURI_SIGNING_PRIVATE_KEY`（与历史 Tauri 0.6.0 的 pubkey /
 *   `watt_service::update::verify::UPDATE_PUBKEY` 对应），
 *   这样 Tauri 0.6.0 存量客户端与 GPUI 新客户端都能验签通过。
 * - 每个平台同时写 `{target}` 与 `{target}-{bundle}` 两个键：前者供 Tauri 0.6.0
 *   使用，后者供 GPUI updater 按 bundle 优先匹配；两者指向同一产物与签名。
 * - 每个产物旁写出 Tauri 兼容的 `<file>.sig` 资产（内容等同 `latest.json` 的 `signature`：
 *   base64 包裹的 minisign 签名文本），供镜像 / 离线校验。
 * - 签名器选择：
 *   1. `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 为空 → minisign CLI（`-W`：私钥未加密）。
 *      trusted comment 携带 `timestamp:...\tfile:...\tversion:...`，GPUI 验签会核对
 *      `version` 字段，防止「新版本号配旧安装包」。
 *   2. 口令非空 → Tauri CLI `signer sign`（官方实现，支持加密私钥；CLI 路径取 `TAURI_CLI`）。
 *      其 trusted comment 只有 `timestamp` 与 `file`，GPUI 验签侧按兼容模式放行（缺省
 *      `version` 允许，出现则必须等于清单版本）。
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
const notesFile = arg('notes-file');
const notes = notesFile
  ? readFileSync(resolve(notesFile), 'utf8').trim()
  : arg('notes', `## Watt Toolkit v${version}`);
const artifacts = argAll('artifact');
const minisign = process.env.MINISIGN || 'minisign';
// TAURI_CLI 可带参数（例如 "npx --yes @tauri-apps/cli" 或 "node path/to/tauri.js"）
const [tauriCli, ...tauriCliArgs] = (process.env.TAURI_CLI || 'tauri').trim().split(/\s+/);
const keyB64 = process.env.TAURI_SIGNING_PRIVATE_KEY;
const keyPassword = process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD || '';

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
  // 私钥为「minisign 私钥文件全文」的 base64
  const keyText = Buffer.from(keyB64.trim(), 'base64').toString('utf8');
  if (!keyText.includes('secret key')) {
    throw new Error('TAURI_SIGNING_PRIVATE_KEY 解码后不是 minisign 私钥');
  }
  // minisign CLI 需要明文密钥文件；Tauri CLI 的 -f 需要 base64 文本文件（与 signer generate 产物一致）
  const minisignKeyFile = join(tmp, 'watt.key');
  const tauriKeyFile = join(tmp, 'watt.key.b64');
  writeFileSync(minisignKeyFile, keyText, { mode: 0o600 });
  // Tauri CLI 的 base64 解码不接受末尾换行，必须原样写入（无 \n）
  writeFileSync(tauriKeyFile, keyB64.trim(), { mode: 0o600 });

  // 子进程环境：去掉可能让 Tauri CLI 误取 -k 的私钥变量，只保留口令
  const tauriEnv = { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: keyPassword };
  delete tauriEnv.TAURI_SIGNING_PRIVATE_KEY;
  delete tauriEnv.TAURI_SIGNING_PRIVATE_KEY_PATH;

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
    const sigPath = `${filePath}.sig`;
    let signature; // base64 包裹的 minisign 签名文本（= latest.json signature 字段）

    if (keyPassword) {
      // 加密私钥：交给 Tauri CLI（stdin 关闭，口令错误/缺失时立即失败而不是挂起等待输入）
      execFileSync(tauriCli, [...tauriCliArgs, 'signer', 'sign', '-f', tauriKeyFile, filePath], {
        stdio: ['ignore', 'inherit', 'inherit'],
        env: tauriEnv,
      });
      if (!existsSync(sigPath)) throw new Error(`Tauri CLI 未生成签名: ${sigPath}`);
      // Tauri CLI 的 .sig 文件内容本身就是 base64 签名（无需再编码）
      signature = readFileSync(sigPath, 'utf8').trim();
    } else {
      const trusted = `timestamp:${timestamp}\tfile:${file}\tversion:${version}`;
      // minisign CLI 默认输出 `<file>.minisig`，这里显式 `-x` 固定为 `<file>.sig`；
      // `-W` 要求私钥未加密：CI 无交互终端，加密私钥会卡在口令输入，让它快速失败。
      execFileSync(minisign, ['-Sm', filePath, '-x', sigPath, '-s', minisignKeyFile, '-W', '-t', trusted], {
        stdio: 'inherit',
      });
      if (!existsSync(sigPath)) throw new Error(`minisign 未生成签名: ${sigPath}`);
      // minisign 输出的是文本签名盒，Tauri/latest.json 侧统一用其 base64
      signature = Buffer.from(readFileSync(sigPath, 'utf8'), 'utf8').toString('base64');
    }

    // 校验签名内容自洽，并落盘 Tauri 兼容的 .sig 资产
    const sigText = Buffer.from(signature, 'base64').toString('utf8');
    if (!sigText.includes('untrusted comment') || !sigText.includes('trusted comment')) {
      throw new Error(`签名内容不是 minisign 签名盒: ${file}`);
    }
    if (!sigText.includes('version:')) {
      console.warn(`警告: ${file} 的 trusted comment 未包含 version 字段（加密私钥经 Tauri CLI 签名）`);
    }
    writeFileSync(sigPath, `${signature}\n`, 'utf8');

    const entry = {
      signature,
      url: `${urlPrefix.replace(/\/$/, '')}/${encodeURIComponent(file)}`,
    };
    platforms[target] = entry;
    platforms[`${target}-${bundle}`] = entry;
    console.log(`已签名: ${target} -> ${file} (${sigText.includes('version:') ? 'version 绑定' : '无 version 字段'})`);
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
  console.log(`已生成: ${outFile} (${Object.keys(platforms).length} 个平台键)`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
