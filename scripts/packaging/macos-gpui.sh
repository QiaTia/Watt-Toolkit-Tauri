#!/usr/bin/env bash
# 打包 GPUI 版 macOS .app 与 .app.tar.gz 更新包。
#
# 用法：
#   APP_BIN=target/release/watt-toolkit-gpui VERSION=1.0.0-gpui.1 \
#   ARCH=aarch64 OUT_DIR=dist bash scripts/packaging/macos-gpui.sh
#
# 可选环境变量：
#   APPLE_SIGNING_IDENTITY  传入后对 .app 做 codesign（--options runtime）
#   ICON                    默认 app/icons/icon.icns
#
# 产物：
#   $OUT_DIR/Watt.Toolkit_<version>_<arch>_app.tar.gz
#   压缩包顶层为 `Watt Toolkit.app`，与 watt-service::update::install::macos_impl 的
#   find_app_bundle 契约一致，可被 GPUI 版与 Tauri 0.6.0 updater 共同识别。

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
trap 'rm -rf "$STAGE"' EXIT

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

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  echo "使用签名身份: $APPLE_SIGNING_IDENTITY"
  /usr/bin/codesign --force --deep --options runtime --sign "$APPLE_SIGNING_IDENTITY" "$APP"
  /usr/bin/codesign --verify --deep --strict "$APP"
fi

mkdir -p "$OUT_DIR"
ARCHIVE="Watt.Toolkit_${VERSION}_${ARCH}_app.tar.gz"
tar -czf "$OUT_DIR/$ARCHIVE" -C "$STAGE" "$APP_NAME.app"
echo "已生成: $OUT_DIR/$ARCHIVE"
