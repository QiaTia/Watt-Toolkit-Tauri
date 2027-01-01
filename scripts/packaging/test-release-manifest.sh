#!/usr/bin/env bash
# scripts/packaging/release-manifest.mjs 回归测试。
#
# 覆盖两条签名路径：
#   1. 未加密私钥 → minisign CLI（trusted comment 含 version: 绑定）；始终运行
#   2. 加密私钥   → Tauri CLI signer（trusted comment 无 version 字段）；仅当设置 TAURI_CLI 时运行
# 每个用例都会校验：latest.json 键齐全、.sig 资产与 signature 一致、minisign -V 真实验签通过。
#
# 依赖：node、minisign（或通过 MINISIGN 指定可执行文件）；加密用例另需 TAURI_CLI
#   TAURI_CLI="npx --yes @tauri-apps/cli" bash scripts/packaging/test-release-manifest.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCRIPT="$ROOT/scripts/packaging/release-manifest.mjs"
MINISIGN="${MINISIGN:-minisign}"
VERSION="9.9.9-test.1"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/watt-manifest-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
mkdir -p dist

b64_file() {
  base64 -w0 "$1" 2>/dev/null || base64 "$1" | tr -d '\n'
}

# 伪造四个平台产物（文件名与 release.yml 的约定一致）
for f in \
  "Watt.Toolkit_${VERSION}_x64-setup.exe" \
  "Watt.Toolkit_${VERSION}_arm64-setup.exe" \
  "Watt.Toolkit_${VERSION}_x64_app.tar.gz" \
  "Watt.Toolkit_${VERSION}_aarch64_app.tar.gz"; do
  printf 'watt-test-%s' "$f" > "dist/$f"
done

run_manifest() {
  local password="$1"
  rm -f dist/latest.json dist/*.sig
  TAURI_SIGNING_PRIVATE_KEY="$KEY_B64" \
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$password" \
  MINISIGN="$MINISIGN" \
  TAURI_CLI="${TAURI_CLI:-tauri}" \
  node "$SCRIPT" \
    --version "$VERSION" \
    --url-prefix "https://example.invalid/download/v${VERSION}" \
    --notes-file "$ROOT/scripts/packaging/release-notes.md" \
    --out-dir dist \
    --artifact "windows-x86_64=dist/Watt.Toolkit_${VERSION}_x64-setup.exe" \
    --artifact "windows-aarch64=dist/Watt.Toolkit_${VERSION}_arm64-setup.exe" \
    --artifact "darwin-x86_64=dist/Watt.Toolkit_${VERSION}_x64_app.tar.gz" \
    --artifact "darwin-aarch64=dist/Watt.Toolkit_${VERSION}_aarch64_app.tar.gz" >/dev/null
}

# check_manifest <expect_version_bound: 1|0>：校验清单结构、.sig 资产与真实验签
check_manifest() {
  local expect_version="$1"
  local pubkey="$2"
  node - "$WORK/dist/latest.json" "$VERSION" "$expect_version" <<'NODE'
const fs = require('node:fs');
const [manifestPath, version, expectVersion] = process.argv.slice(2);
const m = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
if (m.version !== version) throw new Error(`version 不符: ${m.version}`);
if (!m.notes || !m.notes.includes('更新内容')) throw new Error('notes 未从 release-notes.md 读入');
const expectedTargets = ['windows-x86_64', 'windows-aarch64', 'darwin-x86_64', 'darwin-aarch64'];
for (const t of expectedTargets) {
  for (const key of [t, `${t}-${t.startsWith('windows') ? 'nsis' : 'app'}`]) {
    const e = m.platforms[key];
    if (!e) throw new Error(`缺少平台键 ${key}`);
    if (!e.url.startsWith('https://example.invalid/download/')) throw new Error(`url 前缀不符: ${e.url}`);
    const box = Buffer.from(e.signature, 'base64').toString('utf8');
    if (!box.includes('untrusted comment') || !box.includes('trusted comment')) {
      throw new Error(`${key} 的 signature 不是 base64 包裹的 minisign 签名盒`);
    }
    if (expectVersion === '1' && !box.includes(`\tversion:${version}`)) {
      throw new Error(`${key} 的 trusted comment 缺少 version:${version}`);
    }
    const file = decodeURIComponent(e.url.split('/').pop());
    const sigFile = fs.readFileSync(`${manifestPath.replace(/latest\.json$/, '')}${file}.sig`, 'utf8').trim();
    if (sigFile !== e.signature) throw new Error(`${file}.sig 与 latest.json signature 不一致`);
  }
}
console.log(`清单结构 OK（${expectVersion === '1' ? '带 version 绑定' : '无 version 字段'}）`);
NODE

  # 解出签名盒并用 minisign -V 真实验签一个产物
  node - "$WORK/dist/latest.json" "$WORK/box.sig" <<'NODE'
const fs = require('node:fs');
const [manifestPath, out] = process.argv.slice(2);
const m = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
fs.writeFileSync(out, Buffer.from(m.platforms['windows-x86_64'].signature, 'base64'));
NODE
  "$MINISIGN" -Vm "$WORK/dist/Watt.Toolkit_${VERSION}_x64-setup.exe" -p "$pubkey" -x "$WORK/box.sig" >/dev/null
  echo "minisign -V 验签 OK"
}

# ---------- 用例 1：未加密私钥（minisign CLI 路径） ----------
echo "== 用例 1：未加密私钥（minisign 路径）"
"$MINISIGN" -G -W -p "$WORK/pub.key" -s "$WORK/sec.key" >/dev/null 2>&1
KEY_B64="$(b64_file "$WORK/sec.key")"
run_manifest ""
check_manifest 1 "$WORK/pub.key"

# ---------- 用例 2：加密私钥（Tauri CLI 路径） ----------
if [[ -n "${TAURI_CLI:-}" ]]; then
  echo "== 用例 2：加密私钥（Tauri CLI 路径）"
  # shellcheck disable=SC2086
  $TAURI_CLI signer generate -w "$WORK/enc.key" --password "watt-test-pw" >/dev/null 2>&1
  KEY_B64="$(tr -d '\n' < "$WORK/enc.key")"
  # tauri 的 .pub 文件是 base64 包裹的公钥文本；还原成 minisign 公钥文件供 -p 使用
  node -e "const fs=require('node:fs');fs.writeFileSync(process.argv[2],Buffer.from(fs.readFileSync(process.argv[1],'utf8').trim(),'base64'));" \
    "$WORK/enc.key.pub" "$WORK/enc.pub"
  run_manifest "watt-test-pw"
  check_manifest 0 "$WORK/enc.pub"
else
  echo "== 跳过用例 2（未设置 TAURI_CLI）"
fi

echo "release-manifest 回归测试全部通过"
