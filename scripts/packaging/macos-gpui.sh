#!/usr/bin/env bash
# 打包 GPUI 版 macOS：Watt Toolkit.app →（可选）签名 / 公证 / staple → .dmg + .app.tar.gz
#
# 用法：
#   APP_BIN=target/release/watt-toolkit-gpui VERSION=1.0.0-gpui.1 \
#   ARCH=x64 OUT_DIR=dist bash scripts/packaging/macos-gpui.sh
#
# 可选环境变量（与历史 Tauri / tauri-action 发布保持一致）：
#   APPLE_CERTIFICATE            base64 编码的 .p12；提供时脚本导入临时 keychain 并用它签名
#   APPLE_CERTIFICATE_PASSWORD    .p12 口令
#   APPLE_SIGNING_IDENTITY        codesign 身份（证书 Common Name 或 SHA-1）；省略时自动取证书里
#                                 第一个 codesigning 身份
#   KEYCHAIN_PASSWORD             临时 keychain 口令（缺省固定值，仅 CI 临时使用）
#   APPLE_ID / APPLE_PASSWORD / APPLE_TEAM_ID   三者齐全且已签名时用 notarytool 公证并 staple
#   MACOS_SKIP_NOTARIZE=1         跳过公证（本地调试）
#   ICON                          默认 app/icons/icon.icns
#
# 产物：
#   $OUT_DIR/Watt.Toolkit_<version>_<arch>.dmg          首次安装包（含 Applications 快捷方式）
#   $OUT_DIR/Watt.Toolkit_<version>_<arch>_app.tar.gz   自动更新包（顶层为 `Watt Toolkit.app`，
#       与 watt-service::update::install::macos_impl 的 find_app_bundle 契约一致，
#       可被 GPUI 版与 Tauri 0.6.0 updater 共同识别）

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP_NAME="Watt Toolkit"
BUNDLE_ID="net.steampp.watttoolkit"

APP_BIN="${APP_BIN:-$ROOT/target/release/watt-toolkit-gpui}"
VERSION="${VERSION:?必须指定 VERSION}"
ARCH="${ARCH:-$(uname -m)}"
OUT_DIR="${OUT_DIR:-$ROOT/dist}"
ICON="${ICON:-$ROOT/app/icons/icon.icns}"

[[ -f "$APP_BIN" ]] || { echo "找不到 GPUI 二进制: $APP_BIN" >&2; exit 1; }
[[ -f "$ICON" ]] || { echo "找不到图标: $ICON" >&2; exit 1; }

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/watt-gpui-app.XXXXXX")"
KEYCHAIN=""
ORIG_KEYCHAINS=""

cleanup() {
  # 先还原 keychain 搜索列表，再删除临时 keychain（避免留下悬空条目）
  if [[ -n "$KEYCHAIN" ]]; then
    if [[ -n "$ORIG_KEYCHAINS" ]]; then
      # shellcheck disable=SC2086
      /usr/bin/security list-keychains -d user -s $ORIG_KEYCHAINS >/dev/null 2>&1 || true
    fi
    /usr/bin/security delete-keychain "$KEYCHAIN" >/dev/null 2>&1 || true
  fi
  rm -rf "$STAGE"
}
trap cleanup EXIT

APP="$STAGE/$APP_NAME.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$APP_BIN" "$APP/Contents/MacOS/$APP_NAME"
chmod +x "$APP/Contents/MacOS/$APP_NAME"
cp "$ICON" "$APP/Contents/Resources/icon.icns"

# Apple 要求 CFBundleShortVersionString / CFBundleVersion 为点分数字：
# 1.0.0-gpui.1 → 1.0.0（带连字符的预发布标记只保留在文件名 / 更新清单里）
NUMERIC_VERSION="${VERSION%%-*}"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleExecutable</key><string>$APP_NAME</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$NUMERIC_VERSION</string>
  <key>CFBundleVersion</key><string>$NUMERIC_VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

printf 'APPL????' > "$APP/Contents/PkgInfo"

# ---------- 导入签名证书（临时 keychain，脚本结束自动清理） ----------
SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
if [[ -n "${APPLE_CERTIFICATE:-}" ]]; then
  echo "导入 Apple 签名证书到临时 keychain"
  KEYCHAIN="$STAGE/signing.keychain-db"
  P12="$STAGE/cert.p12"
  printf '%s' "$APPLE_CERTIFICATE" | /usr/bin/base64 -D > "$P12"
  KEYCHAIN_PASSWORD="${KEYCHAIN_PASSWORD:-watt-toolkit-ci}"
  /usr/bin/security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
  /usr/bin/security set-keychain-settings -lut 21600 "$KEYCHAIN"
  /usr/bin/security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
  /usr/bin/security import "$P12" -k "$KEYCHAIN" -P "${APPLE_CERTIFICATE_PASSWORD:-}" \
    -A -T /usr/bin/codesign
  /usr/bin/security set-key-partition-list \
    -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" >/dev/null
  rm -f "$P12"

  ORIG_KEYCHAINS="$(/usr/bin/security list-keychains -d user \
    | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//' | tr '\n' ' ')"
  # shellcheck disable=SC2086
  /usr/bin/security list-keychains -d user -s "$KEYCHAIN" $ORIG_KEYCHAINS

  if [[ -z "$SIGN_IDENTITY" ]]; then
    SIGN_IDENTITY="$(/usr/bin/security find-identity -v -p codesigning "$KEYCHAIN" \
      | sed -n 's/.*"\(.*\)"/\1/p' | head -n 1)"
  fi
  if [[ -z "$SIGN_IDENTITY" ]]; then
    echo "::error::导入的证书中没有可用的 codesigning 身份" >&2
    exit 1
  fi
fi

# ---------- 代码签名（hardened runtime + 安全时间戳） ----------
SIGNED=0
if [[ -n "$SIGN_IDENTITY" ]]; then
  echo "代码签名: $SIGN_IDENTITY"
  /usr/bin/codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP"
  /usr/bin/codesign --verify --deep --strict --verbose=2 "$APP"
  SIGNED=1
else
  echo "::warning::未配置签名身份，跳过代码签名（未签名构建首次打开需右键→打开）"
fi

# ---------- 公证 + staple（签名有效且提供 Apple ID 凭据时） ----------
NOTARIZED=0
if [[ "$SIGNED" == 1 && -z "${MACOS_SKIP_NOTARIZE:-}" \
      && -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  echo "提交 Apple 公证（notarytool，通常 1–5 分钟）"
  NOTARY_ZIP="$STAGE/notarize.zip"
  /usr/bin/ditto -c -k --keepParent "$APP" "$NOTARY_ZIP"
  /usr/bin/xcrun notarytool submit "$NOTARY_ZIP" \
    --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
  # staple 把公证票据写入 .app，离线 Gatekeeper 校验也能通过
  /usr/bin/xcrun stapler staple "$APP"
  /usr/bin/xcrun stapler validate "$APP"
  rm -f "$NOTARY_ZIP"
  NOTARIZED=1
elif [[ "$SIGNED" == 1 && -z "${MACOS_SKIP_NOTARIZE:-}" ]]; then
  echo "::warning::已签名但缺少 APPLE_ID / APPLE_PASSWORD / APPLE_TEAM_ID，未做公证（首次打开仍可能被 Gatekeeper 拦截）"
fi

# ---------- 产物 1：自动更新包（tar.gz，顶层为 .app） ----------
mkdir -p "$OUT_DIR"
ARCHIVE="Watt.Toolkit_${VERSION}_${ARCH}_app.tar.gz"
tar -czf "$OUT_DIR/$ARCHIVE" -C "$STAGE" "$APP_NAME.app"
echo "已生成: $OUT_DIR/$ARCHIVE"

# ---------- 产物 2：首次安装 dmg（含 Applications 快捷方式） ----------
DMG_STAGE="$STAGE/dmg"
mkdir -p "$DMG_STAGE"
cp -R "$APP" "$DMG_STAGE/$APP_NAME.app"
ln -s /Applications "$DMG_STAGE/Applications"
DMG="Watt.Toolkit_${VERSION}_${ARCH}.dmg"
rm -f "$OUT_DIR/$DMG"
/usr/bin/hdiutil create -volname "$APP_NAME" -srcfolder "$DMG_STAGE" -fs HFS+ \
  -format UDZO -ov "$OUT_DIR/$DMG" >/dev/null
if [[ "$SIGNED" == 1 ]]; then
  /usr/bin/codesign --force --sign "$SIGN_IDENTITY" --timestamp "$OUT_DIR/$DMG"
fi
echo "已生成: $OUT_DIR/$DMG"

echo "完成（signed=$SIGNED notarized=$NOTARIZED）: $OUT_DIR"
