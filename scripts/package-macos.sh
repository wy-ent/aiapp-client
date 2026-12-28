#!/usr/bin/env bash
# 把 crates/desktop/target/release/aiapp-desktop 组装成一个 macOS 的 aiapp.app 包。
#
# 为什么需要 .app：把文件拖到 Dock 图标上打开，靠的是 LaunchServices 知道这个应用能接收哪
# 些类型的文件。直接跑裸二进制时系统不知道它能收文件，拖上去不会被接受。包里的 Info.plist
# 声明了 CFBundleDocumentTypes（文本 / 数据 / 文件夹），系统把打开的文件发成
# `application:openURLs:`，app 里转成路径打开（见 crates/desktop/src/main.rs）。
#
#   ./scripts/package-macos.sh      # 输出 crates/desktop/target/release/aiapp.app
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DESKTOP="$ROOT/crates/desktop"
BIN="$DESKTOP/target/release/aiapp-desktop"
APP="$DESKTOP/target/release/aiapp.app"

if [[ ! -x "$BIN" ]]; then
  echo "==> 没有找到 $BIN，先构建 release（cargo build --release --offline）"
  (cd "$DESKTOP" && cargo build --release --offline)
fi

echo "==> 组装 $APP"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/aiapp-desktop"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>aiapp</string>
  <key>CFBundleDisplayName</key><string>aiapp</string>
  <key>CFBundleIdentifier</key><string>com.aiapp.desktop</string>
  <key>CFBundleExecutable</key><string>aiapp-desktop</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Text</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.text</string>
        <string>public.data</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Folder</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.folder</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
PLIST

echo "==> 完成：$APP"
echo "    双击打开；把文件 / 文件夹拖到 Dock 上的 aiapp 图标即可用 aiapp 打开。"
