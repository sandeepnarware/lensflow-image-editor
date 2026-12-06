#!/usr/bin/env bash
# Fills LensFlow's FFmpeg mirror: the release `ffmpeg-<version>` of this repository, whose
# assets the app (crates/lf-ai/src/assets.rs, `ffmpeg()`) and fetch-ffmpeg.sh try before
# BtbN's own release (BtbN prunes old autobuilds). Each pinned archive is fetched from
# upstream with fetch-ffmpeg.sh --archive, so it is checked against its size and SHA-256
# before it is uploaded; FFmpeg's source tarball goes beside them (the LGPL's offer), and so
# does any extra file given (the macOS builds from .github/workflows/ffmpeg.yml).
#
# Needs the GitHub CLI signed in with write access to the repository: GH_TOKEN (a token with
# contents: write; in Actions, the workflow's GITHUB_TOKEN) or `gh auth login`. Nothing here
# holds a credential.
#
# A file the release already has is left as it is: the app pins the mirror's copy, and a
# macOS build is not reproducible, so replacing it would break its pin. --replace overwrites
# (only before the new file's pin is pasted).
#
# Usage: bash scripts/release/mirror-ffmpeg.sh [--dry-run] [--replace] [extra-file ...]
# Environment:
#   LF_MIRROR_REPO  owner/name of the repository (default sandeepnarware/lensflow-image-editor)
set -euo pipefail

dry=""
replace=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1; shift ;;
    --replace) replace=1; shift ;;
    *) break ;;
  esac
done
here="$(cd "$(dirname "$0")" && pwd)"
repo="${LF_MIRROR_REPO:-sandeepnarware/lensflow-image-editor}"
tag="ffmpeg-8.1.4"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
for target in windows-x64 windows-arm64 linux-x64 linux-arm64 source; do
  LF_FFMPEG_NO_MIRROR=1 bash "$here/fetch-ffmpeg.sh" "$target" "$work" --archive
done
for extra in "$@"; do
  cp "$extra" "$work/"
done

echo "files for $repo, release $tag:"
(cd "$work" && for f in *; do
  printf '  %s  %s bytes  %s\n' "$f" "$(wc -c < "$f" | tr -d ' ')" \
    "$( (sha256sum "$f" 2>/dev/null || shasum -a 256 "$f") | cut -d' ' -f1)"
done)
if [ -n "$dry" ]; then
  echo "dry run: nothing uploaded"
  exit 0
fi

if ! gh release view "$tag" --repo "$repo" >/dev/null 2>&1; then
  gh release create "$tag" --repo "$repo" --title "FFmpeg 8.1.4 (LGPL) mirror" --latest=false \
    --notes "Pinned LGPL FFmpeg builds that lensflow-ImageEditor runs for highlight reels (checked by size and SHA-256 in crates/lf-ai/src/assets.rs and scripts/release/fetch-ffmpeg.sh), and FFmpeg's source (ffmpeg-8.1.4.tar.xz). Windows/Linux builds: https://github.com/BtbN/FFmpeg-Builds release autobuild-2026-12-03-12-48. FFmpeg is LGPL-2.1-or-later. Not an app release."
fi
have="$(gh release view "$tag" --repo "$repo" --json assets --jq '.assets[].name')"
upload=()
for f in "$work"/*; do
  name="$(basename "$f")"
  if [ -z "$replace" ] && printf '%s\n' "$have" | grep -qxF "$name"; then
    echo "kept: $name is already mirrored"
  else
    upload+=("$f")
  fi
done
if [ "${#upload[@]}" -gt 0 ]; then
  gh release upload "$tag" --repo "$repo" --clobber "${upload[@]}"
fi
echo "ok: mirrored to https://github.com/$repo/releases/tag/$tag"
