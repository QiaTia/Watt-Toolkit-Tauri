#!/usr/bin/env node
/**
 * 将 `ui/src/locales/*.ts`（Vue i18n 语言包）转换为 `app/locales/*.json`（rust-i18n）。
 *
 * - 一次性脚本（M3）：客户端迁移完成后 `ui/` 会在 M6 删除，之后 `app/locales/*.json`
 *   成为唯一事实来源；改动语言包直接改 JSON 即可（无需再跑本脚本）。
 * - 占位符语法：Vue i18n `{name}` → rust-i18n `%{name}`。
 * - 额外合并 GPUI 壳专用键（`shell.*`，Vue 侧不存在）。
 *
 * 用法：`node scripts/convert-locales.mjs`
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SRC_DIR = path.join(ROOT, 'ui', 'src', 'locales');
const OUT_DIR = path.join(ROOT, 'app', 'locales');

/** 语言代码 → 源文件名（zh-Hans 为主语言，含 Schema 导出） */
const LOCALES = [
  { code: 'zh-Hans', file: 'zh-Hans.ts' },
  { code: 'zh-Hant', file: 'zh-Hant.ts' },
  { code: 'ja', file: 'ja.ts' },
  { code: 'en', file: 'en.ts' },
  { code: 'fr', file: 'fr.ts' },
];

/** GPUI 壳专用键（Vue 侧没有） */
const EXTRA = {
  'zh-Hans': {
    shell: {
      nav: '导航',
      placeholder: '该页面将在 M4 阶段迁移，当前为 M3 外壳占位。',
    },
  },
  'zh-Hant': {
    shell: {
      nav: '導覽',
      placeholder: '此頁面將在 M4 階段遷移，目前為 M3 外殼佔位。',
    },
  },
  ja: {
    shell: {
      nav: 'ナビゲーション',
      placeholder: 'このページは M4 で移行予定です（現在は M3 シェルのプレースホルダー）。',
    },
  },
  en: {
    shell: {
      nav: 'Navigation',
      placeholder: 'This page will be migrated in M4; placeholder for the M3 shell.',
    },
  },
  fr: {
    shell: {
      nav: 'Navigation',
      placeholder: 'Cette page sera migrée en M4 ; placeholder de la coque M3.',
    },
  },
};

/** 读取 TS 语言包（去掉 TS 语法后作为 JS 对象字面量求值） */
function loadLocaleTs(file) {
  let code = fs.readFileSync(path.join(SRC_DIR, file), 'utf8');
  code = code
    .replace(/^\s*import[^\n]*$/gm, '')
    .replace(/^\s*const\s+\w+\s*(?::\s*\w+)?\s*=\s*/m, 'module.exports = ')
    .replace(/^\s*export\s+default\s+\w+;?\s*$/gm, '')
    .replace(/^\s*export\s+type[^\n]*$/gm, '');
  const module = { exports: {} };
  new Function('module', code)(module);
  return module.exports;
}

/** 递归转换：`{name}` → `%{name}` */
function convertPlaceholders(value) {
  if (typeof value === 'string') {
    return value.replace(/\{([a-zA-Z_][a-zA-Z0-9_]*)\}/g, '%{$1}');
  }
  if (Array.isArray(value)) return value.map(convertPlaceholders);
  if (value && typeof value === 'object') {
    const out = {};
    for (const [k, v] of Object.entries(value)) out[k] = convertPlaceholders(v);
    return out;
  }
  return value;
}

function deepMerge(base, extra) {
  for (const [k, v] of Object.entries(extra)) {
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      base[k] = deepMerge(base[k] && typeof base[k] === 'object' ? base[k] : {}, v);
    } else {
      base[k] = v;
    }
  }
  return base;
}

function countLeaves(obj) {
  let n = 0;
  for (const v of Object.values(obj)) {
    if (typeof v === 'string') n += 1;
    else if (v && typeof v === 'object') n += countLeaves(v);
  }
  return n;
}

fs.mkdirSync(OUT_DIR, { recursive: true });

const schemaKeys = new Set();
const converted = new Map();

for (const { code, file } of LOCALES) {
  const raw = loadLocaleTs(file);
  const merged = deepMerge(convertPlaceholders(raw), EXTRA[code] ?? {});
  converted.set(code, merged);
  for (const key of flattenKeys(merged)) schemaKeys.add(key);
  console.log(`[convert] ${code}: ${countLeaves(merged)} keys`);
}

// 键集合一致性校验：以 zh-Hans 为基准，缺失键报错（避免切换语言时显示原始 key）
const baseKeys = flattenKeys(converted.get('zh-Hans'));
for (const { code } of LOCALES) {
  const keys = new Set(flattenKeys(converted.get(code)));
  const missing = baseKeys.filter((k) => !keys.has(k));
  if (missing.length > 0) {
    console.error(`[convert] ${code} 缺少 ${missing.length} 个键：${missing.slice(0, 5).join(', ')}…`);
    process.exitCode = 1;
  }
}

// 检查是否残留未转换的 {placeholder}
for (const { code } of LOCALES) {
  const json = JSON.stringify(converted.get(code));
  const leftover = json.match(/(?<!%)\{[a-zA-Z_][a-zA-Z0-9_]*\}/g);
  if (leftover) {
    console.error(`[convert] ${code} 仍有未转换占位符: ${[...new Set(leftover)].join(', ')}`);
    process.exitCode = 1;
  }
}

for (const { code } of LOCALES) {
  const outFile = path.join(OUT_DIR, `${code}.json`);
  fs.writeFileSync(outFile, `${JSON.stringify(converted.get(code), null, 2)}\n`, 'utf8');
  console.log(`[convert] wrote ${path.relative(ROOT, outFile)}`);
}

function flattenKeys(obj, prefix = '') {
  const out = [];
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object' && !Array.isArray(v)) out.push(...flattenKeys(v, key));
    else out.push(key);
  }
  return out;
}
