#!/usr/bin/env bash
# 构建阅伴 macOS App 包（默认只输出到 dist/阅伴.app，不安装到 /Applications，不自动发包）。
# 用法：
#   ./Scripts/build-app.sh            # 构建到 dist/阅伴.app
#   ./Scripts/build-app.sh --install  # 另外复制到 ~/Applications/阅伴.app（用户明确要安装时才用）
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "==> 1/4 生成图标"
python3 Scripts/make_icon.py >/dev/null

echo "==> 2/4 cargo build --release"
cargo build --release --bin fxrbook

VERSION="${FXR_VERSION:-$(grep '^version = ' Cargo.toml | head -1 | cut -d'"' -f2)}"
APP_DIR="dist/阅伴.app"
echo "==> 3/4 组装 $APP_DIR"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp target/release/fxrbook "$APP_DIR/Contents/MacOS/fxrbook"
cp build/AppIcon.icns "$APP_DIR/Contents/Resources/AppIcon.icns"
cp assets/fonts/OFL.txt "$APP_DIR/Contents/Resources/OFL.txt" 2>/dev/null || true

cat > "$APP_DIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>阅伴</string>
    <key>CFBundleExecutable</key>
    <string>fxrbook</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>com.fxrbook.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>阅伴</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsArbitraryLoads</key>
        <true/>
    </dict>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>PDF 文档</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>CFBundleTypeExtensions</key>
            <array><string>pdf</string></array>
        </dict>
        <dict>
            <key>CFBundleTypeName</key>
            <string>EPUB 电子书</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSHandlerRank</key>
            <string>Alternate</string>
            <key>CFBundleTypeExtensions</key>
            <array><string>epub</string></array>
        </dict>
    </array>
</dict>
</plist>
PLIST
printf 'APPL????' > "$APP_DIR/Contents/PkgInfo"

echo "==> 4/4 ad-hoc 签名与校验"
xattr -dr com.apple.quarantine "$APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

if [[ "${1:-}" == "--install" ]]; then
    DEST="$HOME/Applications/阅伴.app"
    mkdir -p "$HOME/Applications"
    rm -rf "$DEST"
    cp -R "$APP_DIR" "$DEST"
    echo "已安装到：$DEST"
fi

echo "完成：$ROOT/$APP_DIR"
