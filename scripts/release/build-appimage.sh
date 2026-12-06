#!/usr/bin/env bash
# Builds the Linux AppImage: lensflow-ImageEditor-<version>-linux-<arch>.AppImage (and its
# .sha256) in <out-dir>.
#
# 1. cargo build --release -p lf-app (unless --no-build).
# 2. An AppDir laid out as the app expects:
#      AppRun                                  packaging/linux/AppRun (LD_LIBRARY_PATH=usr/lib)
#      lensflow-image-editor.desktop, .png, .DirIcon
#      usr/bin/lensflow-image-editor
#      usr/bin/ffmpeg                          the pinned LGPL build (fetch-ffmpeg.sh); reel.rs
#                                              looks beside the binary first (and in $APPDIR)
#      usr/lib/libvulkan.so.1                  the Vulkan loader (the drivers stay the system's)
#      usr/share/applications/, usr/share/icons/hicolor/<n>x<n>/apps/
#      usr/share/doc/lensflow-image-editor/    LICENSE, NOTICE, FFMPEG-README.txt (the LGPL
#                                              source offer), FFMPEG-COPYING.LGPLv2.1,
#                                              FFMPEG-LICENSE.txt
#    The AI tools ship nothing: ONNX Runtime and the models are downloaded, pinned, on first
#    use (lf_ai::assets), into the user's cache, never into the read-only AppImage.
# 3. appimagetool and the AppImage runtime, both pinned by SHA-256 below and cached in
#    target/appimage-tools/, pack it (run with APPIMAGE_EXTRACT_AND_RUN=1, so no FUSE is
#    needed on the build machine).
# 4. A smoke test (unless --no-smoke): the AppImage is extracted, the layout checked, the
#    packaged binary's --version compared with the workspace version and FFmpeg run.
#
# Usage: bash scripts/release/build-appimage.sh [options]
#   --arch <x86_64|aarch64>  the AppImage's architecture (default: this machine's)
#   --target <triple>        cargo --target (the binary is then target/<triple>/release/)
#   --no-build               use the binary already built
#   --ffmpeg-dir <dir>       a folder fetch-ffmpeg.sh already filled (default: fetched here)
#   --out <dir>              where the AppImage goes (default: dist)
#   --no-smoke               skip step 4 (an AppImage for another architecture)
# Environment:
#   LF_APPIMAGE_NO_VULKAN=1  do not bundle libvulkan.so.1 (a machine without it)
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

arch="$(uname -m)"
target=""
build=1
smoke=1
ffmpeg_dir=""
out="dist"
while [ $# -gt 0 ]; do
  case "$1" in
    --arch) arch="${2:?--arch needs a value}"; shift 2 ;;
    --target) target="${2:?--target needs a value}"; shift 2 ;;
    --no-build) build=0; shift ;;
    --ffmpeg-dir) ffmpeg_dir="${2:?--ffmpeg-dir needs a value}"; shift 2 ;;
    --out) out="${2:?--out needs a value}"; shift 2 ;;
    --no-smoke) smoke=0; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

# The pins: appimagetool 1.9.1 and the type2 runtime 20251108 (both immutable release tags;
# the hashes are the files' own, checked against GitHub's asset digests). appimagetool runs on
# this machine; the runtime is the AppImage's architecture. Without --runtime-file
# appimagetool would download the moving "continuous" runtime.
tool_version="1.9.1"
runtime_version="20251108"
case "$(uname -m)" in
  x86_64) tool_file="appimagetool-x86_64.AppImage"; tool_size=15092216
    tool_sha="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0" ;;
  aarch64) tool_file="appimagetool-aarch64.AppImage"; tool_size=14678536
    tool_sha="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158" ;;
  *) echo "FAIL: no appimagetool for $(uname -m)" >&2; exit 2 ;;
esac
case "$arch" in
  x86_64) runtime_file="runtime-x86_64"; runtime_size=944632
    runtime_sha="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
    ffmpeg_target="linux-x64"; triple_arch="x86_64" ;;
  aarch64) runtime_file="runtime-aarch64"; runtime_size=936456
    runtime_sha="00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"
    ffmpeg_target="linux-arm64"; triple_arch="aarch64" ;;
  *) echo "FAIL: unknown --arch $arch (x86_64 or aarch64)" >&2; exit 2 ;;
esac

version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[ -n "$version" ] || { echo "FAIL: no [workspace.package] version in Cargo.toml" >&2; exit 1; }
name="lensflow-ImageEditor-$version-linux-$arch.AppImage"
app="lensflow-image-editor"

sha256() { sha256sum "$1" | cut -d' ' -f1; }
download() { # url dest
  if command -v curl >/dev/null 2>&1; then curl -fL --retry 3 -o "$2" "$1"
  else wget -q --tries=3 -O "$2" "$1"; fi
}
# A pinned file in target/appimage-tools/, downloaded once and checked every time.
pinned() { # url file size sha
  local dir="target/appimage-tools" f
  f="$dir/$2"
  mkdir -p "$dir"
  if [ ! -f "$f" ] || [ "$(sha256 "$f")" != "$4" ]; then
    rm -f "$f"
    download "$1" "$f.part"
    mv "$f.part" "$f"
  fi
  local size; size=$(wc -c < "$f" | tr -d ' ')
  if [ "$size" != "$3" ] || [ "$(sha256 "$f")" != "$4" ]; then
    rm -f "$f"
    echo "FAIL: $1 does not match its pin (size $size, expected $3)" >&2; exit 1
  fi
  echo "ok: $2 matches its pin" >&2
  printf '%s\n' "$f"
}

# 1. The binary.
cargo_args=(build --release --locked -p lf-app)
bin_dir="target/release"
if [ -n "$target" ]; then
  cargo_args+=(--target "$target")
  bin_dir="target/$target/release"
fi
if [ "$build" = 1 ]; then cargo "${cargo_args[@]}"; fi
bin="$bin_dir/$app"
[ -x "$bin" ] || { echo "FAIL: $bin is not built" >&2; exit 1; }
case "$(file -b "$bin")" in
  *"$( [ "$triple_arch" = x86_64 ] && echo x86-64 || echo aarch64 )"*) ;;
  *) echo "FAIL: $bin is not a $arch binary ($(file -b "$bin"))" >&2; exit 1 ;;
esac

# FFmpeg: fetched here unless a folder already holds it (the release workflow fetches once
# into the binary's folder for the .deb and passes it here).
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [ -z "$ffmpeg_dir" ]; then
  ffmpeg_dir="$work/ffmpeg"
  bash scripts/release/fetch-ffmpeg.sh "$ffmpeg_target" "$ffmpeg_dir"
fi
[ -x "$ffmpeg_dir/ffmpeg" ] || { echo "FAIL: no ffmpeg in $ffmpeg_dir (run fetch-ffmpeg.sh $ffmpeg_target)" >&2; exit 1; }

# 2. The AppDir.
appdir="$work/AppDir"
doc="$appdir/usr/share/doc/$app"
mkdir -p "$appdir/usr/bin" "$appdir/usr/lib" "$appdir/usr/share/applications" "$doc"
install -m 755 packaging/linux/AppRun "$appdir/AppRun"
install -m 755 "$bin" "$appdir/usr/bin/$app"
install -m 755 "$ffmpeg_dir/ffmpeg" "$appdir/usr/bin/ffmpeg"
install -m 644 "packaging/linux/$app.desktop" "$appdir/usr/share/applications/$app.desktop"
install -m 644 "packaging/linux/$app.desktop" "$appdir/$app.desktop"
for s in 16 24 32 48 64 128 256 512; do
  install -D -m 644 "packaging/icons/$s.png" "$appdir/usr/share/icons/hicolor/${s}x${s}/apps/$app.png"
done
install -m 644 packaging/icons/256.png "$appdir/$app.png"
ln -s "$app.png" "$appdir/.DirIcon"
install -m 644 LICENSE "$doc/LICENSE"
install -m 644 NOTICE "$doc/NOTICE"
install -m 644 packaging/ffmpeg/FFMPEG-README.txt "$doc/FFMPEG-README.txt"
install -m 644 packaging/ffmpeg/COPYING.LGPLv2.1 "$doc/FFMPEG-COPYING.LGPLv2.1"
if [ -f "$ffmpeg_dir/FFMPEG-LICENSE.txt" ]; then
  install -m 644 "$ffmpeg_dir/FFMPEG-LICENSE.txt" "$doc/FFMPEG-LICENSE.txt"
fi

# The Vulkan loader (wgpu opens libvulkan.so.1 at run time); the ICDs (Mesa, NVIDIA) are the
# system's driver and are never bundled.
if [ "${LF_APPIMAGE_NO_VULKAN:-}" != "1" ]; then
  vk=""
  for d in "/usr/lib/$triple_arch-linux-gnu" /usr/lib64 /usr/lib; do
    if [ -e "$d/libvulkan.so.1" ]; then vk="$d/libvulkan.so.1"; break; fi
  done
  [ -n "$vk" ] || { echo "FAIL: no libvulkan.so.1 for $arch (apt-get install libvulkan1, or LF_APPIMAGE_NO_VULKAN=1)" >&2; exit 1; }
  case "$(file -bL "$vk")" in
    *"$( [ "$triple_arch" = x86_64 ] && echo x86-64 || echo aarch64 )"*) ;;
    *) echo "FAIL: $vk is not a $arch library" >&2; exit 1 ;;
  esac
  install -m 644 "$(readlink -f "$vk")" "$appdir/usr/lib/libvulkan.so.1"
fi

echo "The binary's libraries (glibc and the system's own; anything else must be bundled):"
ldd "$appdir/usr/bin/$app" 2>/dev/null | sed 's/^/  /' || echo "  (ldd cannot read a $arch binary here)"

# 3. Pack.
tool="$(pinned "https://github.com/AppImage/appimagetool/releases/download/$tool_version/$tool_file" \
  "$tool_file" "$tool_size" "$tool_sha")"
runtime="$(pinned "https://github.com/AppImage/type2-runtime/releases/download/$runtime_version/$runtime_file" \
  "$runtime_file" "$runtime_size" "$runtime_sha")"
chmod +x "$tool"
mkdir -p "$out"
rm -f "$out/$name" "$out/$name.sha256"
ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 VERSION="$version" \
  "$tool" --no-appstream --runtime-file "$runtime" "$appdir" "$out/$name"
chmod 755 "$out/$name"
(cd "$out" && sha256sum "$name" > "$name.sha256")
echo "ok: $out/$name ($(wc -c < "$out/$name" | tr -d ' ') bytes, SHA-256 $(cut -d' ' -f1 "$out/$name.sha256"))"

# 4. Smoke: what the photographer gets, extracted (no FUSE needed).
if [ "$smoke" = 1 ]; then
  image="$(cd "$out" && pwd)/$name"
  (cd "$work" && "$image" --appimage-extract >/dev/null)
  sq="$work/squashfs-root"
  for f in AppRun "usr/bin/$app" usr/bin/ffmpeg "$app.desktop" "$app.png" \
    usr/share/doc/$app/NOTICE usr/share/doc/$app/FFMPEG-README.txt usr/share/doc/$app/FFMPEG-COPYING.LGPLv2.1; do
    [ -e "$sq/$f" ] || { echo "FAIL: the AppImage lacks $f" >&2; exit 1; }
  done
  got="$(APPDIR="$sq" APPIMAGE="$image" "$sq/AppRun" --version)"
  case "$got" in
    "lensflow-ImageEditor $version "*) echo "ok: AppRun --version: $got" ;;
    *) echo "FAIL: AppRun --version printed '$got', expected lensflow-ImageEditor $version" >&2; exit 1 ;;
  esac
  if "$sq/usr/bin/ffmpeg" -hide_banner -version | head -n 1 | grep -q '^ffmpeg version'; then
    echo "ok: the bundled FFmpeg runs ($("$sq/usr/bin/ffmpeg" -hide_banner -version | head -n 1))"
  else
    echo "FAIL: the bundled FFmpeg does not run" >&2; exit 1
  fi
fi
