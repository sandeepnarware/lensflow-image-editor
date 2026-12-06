#!/usr/bin/env bash
# Fetches the pinned LGPL FFmpeg build that the highlight reels run, for an installer to ship
# beside the app's executable (the app looks there first, then in its AI folder, where it
# downloads the same file on first use, then on the PATH). Each download is checked against
# the size and SHA-256 pinned here, which must match `ffmpeg()` in
# crates/lf-ai/src/assets.rs (a test there compares them). Only the `ffmpeg` program is
# kept, with FFmpeg's licence and packaging/ffmpeg/FFMPEG-README.txt (what it is and where its
# source is: the LGPL's offer). FFmpeg is LGPL-2.1-or-later and is run as a separate program,
# never linked (see NOTICE).
#
# Each file is fetched from LensFlow's mirror first (release assets of this repository under
# the tag ffmpeg-<version>, filled by scripts/release/mirror-ffmpeg.sh) and from BtbN's dated
# release second, since BtbN prunes old autobuilds. Both must match the same pin.
#
# Usage: bash scripts/release/fetch-ffmpeg.sh <target> <out-dir> [--archive]
#   target: windows-x64 | windows-arm64 | linux-x64 | linux-arm64 | macos-arm64 | macos-x64
#           | source (FFmpeg's own source tarball, for the mirror; implies --archive)
#   --archive: keep the checked download itself in <out-dir> (for the mirror), not the program.
# Environment:
#   LF_FFMPEG_MIRROR     the mirror's address (default: this repository's ffmpeg-8.1.4 release)
#   LF_FFMPEG_NO_MIRROR  set to 1 to skip the mirror (mirror-ffmpeg.sh, filling the mirror)
#   LF_FFMPEG_MIRROR_ONLY  set to 1 to try only the mirror (checking that it is complete)
set -euo pipefail

target="${1:?target: windows-x64, windows-arm64, linux-x64, linux-arm64, macos-arm64, macos-x64 or source}"
out="${2:?out-dir}"
archive_only="${3:-}"
root="$(cd "$(dirname "$0")/../.." && pwd)"

version="8.1.4"
mirror="${LF_FFMPEG_MIRROR:-https://github.com/sandeepnarware/lensflow-image-editor/releases/download/ffmpeg-8.1.4}"
btbn="https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48"
upstream="$btbn"

case "$target" in
  windows-x64)
    file="ffmpeg-n8.1.4-win64-lgpl-8.1.zip"; size=171084773
    sha="d81f1df9a5a09e246d64e8b92e9f674bb05bde97765f7a2e4c138c0c1f6d003b"; member="ffmpeg.exe" ;;
  windows-arm64)
    file="ffmpeg-n8.1.4-winarm64-lgpl-8.1.zip"; size=118847929
    sha="4c94afe81f0cd901b541b3506ebcbd87740bed4622b7fa1837e3e317d1fa80d8"; member="ffmpeg.exe" ;;
  linux-x64)
    file="ffmpeg-n8.1.4-linux64-lgpl-8.1.tar.xz"; size=56624184
    sha="2dbce42648845a3c2f6907208a95b85e2e53eb1665ecd3fce2af1bcf8f7ca19f"; member="ffmpeg" ;;
  linux-arm64)
    file="ffmpeg-n8.1.4-linuxarm64-lgpl-8.1.tar.xz"; size=48501036
    sha="bc5fb8d961125fa7644125619a868c4c4462655c62b1f4387003c614692b69aa"; member="ffmpeg" ;;
  # Built by .github/workflows/ffmpeg.yml (LGPL, VideoToolbox, no libass) and served only from
  # the mirror. Paste the size and SHA-256 that run prints here and into assets.rs.
  macos-arm64)
    file="ffmpeg-n8.1.4-macos-arm64-lgpl.tar.xz"; size=""; sha=""; member="ffmpeg"; upstream="" ;;
  macos-x64)
    file="ffmpeg-n8.1.4-macos-x64-lgpl.tar.xz"; size=""; sha=""; member="ffmpeg"; upstream="" ;;
  source)
    file="ffmpeg-8.1.4.tar.xz"; size=11782376
    sha="8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac"; member=""
    upstream="https://ffmpeg.org/releases"; archive_only="--archive" ;;
  *) echo "unknown target: $target" >&2; exit 2 ;;
esac

if [ -z "$sha" ]; then
  echo "FAIL: $target has no pinned FFmpeg yet: run .github/workflows/ffmpeg.yml and paste its pin (docs/release.md)" >&2
  exit 3
fi

sources=()
if [ "${LF_FFMPEG_NO_MIRROR:-}" != "1" ]; then sources+=("$mirror"); fi
if [ -n "$upstream" ] && [ "${LF_FFMPEG_MIRROR_ONLY:-}" != "1" ]; then sources+=("$upstream"); fi
if [ "${#sources[@]}" -eq 0 ]; then
  echo "FAIL: no address left to try for $target (LF_FFMPEG_NO_MIRROR / LF_FFMPEG_MIRROR_ONLY)" >&2; exit 1
fi

sha256() { (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
got=""
for base in "${sources[@]}"; do
  rm -f "$work/$file"
  if ! curl -fL --retry 3 -o "$work/$file" "$base/$file"; then
    echo "warn: $file is not at $base" >&2; continue
  fi
  got_size=$(wc -c < "$work/$file" | tr -d ' ')
  if [ "$got_size" != "$size" ]; then
    echo "warn: $file from $base is $got_size bytes, expected $size" >&2; continue
  fi
  got_sha=$(sha256 "$work/$file")
  if [ "$got_sha" != "$sha" ]; then
    echo "warn: $file from $base has SHA-256 $got_sha, expected $sha" >&2; continue
  fi
  got="$base"; break
done
if [ -z "$got" ]; then
  echo "FAIL: no source served the pinned $file (${sources[*]})" >&2; exit 1
fi
echo "ok: $file from $got matches its pin"

mkdir -p "$out"
if [ "$archive_only" = "--archive" ]; then
  cp "$work/$file" "$out/$file"
  echo "ok: $out/$file"
  exit 0
fi

mkdir -p "$work/x"
case "$file" in
  *.zip) unzip -q "$work/$file" -d "$work/x" ;;
  *.tar.xz) tar -xJf "$work/$file" -C "$work/x" ;;
esac
found="$(find "$work/x" -type f -name "$member" -path '*/bin/*' | head -n 1)"
if [ -z "$found" ]; then
  echo "FAIL: no $member in $file" >&2; exit 1
fi
cp "$found" "$out/$member"
chmod +x "$out/$member"
# The licence and the source offer travel with the program.
lic="$(find "$work/x" -maxdepth 2 -type f -name 'LICENSE*' | head -n 1)"
if [ -n "$lic" ]; then cp "$lic" "$out/FFMPEG-LICENSE.txt"; fi
cp "$root/packaging/ffmpeg/FFMPEG-README.txt" "$out/FFMPEG-README.txt"
echo "ok: $out/$member (FFmpeg $version, LGPL)"
