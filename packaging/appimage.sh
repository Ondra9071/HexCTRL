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
cp packaging/hexctrl.desktop packaging/70-hexctrl.rules LICENSE THIRD_PARTY_LICENSES "$work/AppDir/"
"$work/AppDir/usr/bin/hexctrl" icon "$work/AppDir/hexctrl.png"
ln -s usr/bin/hexctrl "$work/AppDir/AppRun"

# Fixed versions with checksums: a changed download stops the build.
fetch() { # url, sha256, target
  curl -fsSL -o "$3" "$1"
  echo "$2  $3" | sha256sum --check --quiet
}
fetch https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
  ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 "$work/appimagetool"
# Without this, appimagetool downloads whatever runtime is the newest.
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
  2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d "$work/runtime"
chmod +x "$work/appimagetool"
# Unlink first: overwriting an AppImage that is running would break it.
rm -f dist/hexctrl-x86_64.AppImage
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" --runtime-file "$work/runtime" "$work/AppDir" dist/hexctrl-x86_64.AppImage
