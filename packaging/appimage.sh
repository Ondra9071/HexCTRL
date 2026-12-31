#!/bin/bash
# Packs the release build into dist/hexctrl-x86_64.AppImage.
# The result needs a glibc at least as new as the machine it was built on.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/AppDir/usr/bin" dist
cp "${CARGO_TARGET_DIR:-target}/release/hexctrl" "$work/AppDir/usr/bin/"
cp packaging/hexctrl.desktop packaging/99-coolermaster-lcd.rules "$work/AppDir/"
"$work/AppDir/usr/bin/hexctrl" icon "$work/AppDir/hexctrl.png"
ln -s usr/bin/hexctrl "$work/AppDir/AppRun"

curl -fsSL -o "$work/appimagetool" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x "$work/appimagetool"
# Unlink first: overwriting an AppImage that is running would break it.
rm -f dist/hexctrl-x86_64.AppImage
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" "$work/AppDir" dist/hexctrl-x86_64.AppImage
