# Release notes for maintainers

How a release is built (`.github/workflows/build.yml`, `scripts/release/build-appimage.sh`),
FFmpeg in the installers, its mirror, and the macOS build. Publishing to LensFlow's own
download page (Azure upload, `platform/releases`) is Part 2d tasks 4 and 5 of
`docs/plans/2026-10-26-packaging-and-release.md` and is not built yet.

## Building a release

1. Set `[workspace.package] version` in `Cargo.toml` (lf-app inherits it), land it on `main`.
2. Push the tag: `git tag v<version> && git push origin v<version>`. The tag must equal the
   version (`v0.2.0` for `0.2.0`); the workflow's `version` job fails otherwise.
3. **Build** runs (`.github/workflows/build.yml`; also by hand from Actions, with "release"
   ticked to attach the files, unticked to keep them as the run's artifacts only):
   - `test` (Linux on lavapipe, Windows on WARP): `cargo fmt --check`, clippy, `check-packaging.sh`
     and `cargo test --workspace`, skipping the parity suite (`lf-pipeline/tests/parity.rs`, by
     its seven test names with `--exact`), which `ci.yml` runs on lavapipe for the same commit.
   - `windows (x64, arm64)`: `cargo build --release --locked --target <triple>`,
     `fetch-ffmpeg.sh windows-<arch> target/<triple>/release`, WiX 4.0.6
     (`wix build packaging/windows/main.wxs -arch <arch> -d Version= -d BinDir=`), then a smoke
     run: an administrative extract (`msiexec /a`), the exe's `--version` against the version,
     FFmpeg and its licence files beside it.
   - `linux (x86_64, aarch64)` on Ubuntu 22.04 (the glibc baseline): `cargo build --release
     --locked`, `fetch-ffmpeg.sh linux-<arch> target/release`, the .deb (cargo-deb 3.8.0,
     `cargo deb -p lf-app --no-build`), smoked from `dpkg-deb -x`, then the AppImage
     (`build-appimage.sh --no-build --ffmpeg-dir target/release`, which smokes it).
   - `release`: every installer and its `.sha256` attached to the **draft** release
     `v<version>` (created with generated notes, or the files replaced when the draft already
     exists; a published release is never touched). Only the workflow's `GITHUB_TOKEN`.
4. Check the draft (the run's summary lists each file's size and SHA-256), then publish it
   on GitHub by hand.

The arm64 builds run on GitHub's arm64 runners (`windows-11-arm`, `ubuntu-22.04-arm`, free
for public repositories) with `continue-on-error`: a failure there leaves those files out of
the draft without stopping the release.

File names: `lensflow-ImageEditor-<version>-windows-<x64|arm64>.msi`,
`lensflow-ImageEditor_<version>_<amd64|arm64>.deb`,
`lensflow-ImageEditor-<version>-linux-<x86_64|aarch64>.AppImage`.

### Signing

Windows signing is optional: with the repository secrets `WINDOWS_CERT_PFX_BASE64` (the .pfx,
base64) and `WINDOWS_CERT_PASSWORD`, the exe is signed before the MSI is built and the MSI
after (`signtool`, SHA-256, DigiCert timestamp); without them both are left unsigned and the
summary row says `unsigned`. The .pfx is written to the runner's temp folder and deleted in an
`always()` step. Linux packages are not signed (their `.sha256` files are attached).

### macOS

Not built yet: `packaging/macos/` holds the bundle inputs, but there is no `.app`/DMG
assembly and FFmpeg has no macOS pin (below). `build.yml` ends with a commented `macos` job
to fill in then (universal binary through `lipo`, `codesign`/notarisation with the
`APPLE_*` secrets of the Part 2d plan when present).

## The AppImage

`bash scripts/release/build-appimage.sh [--arch x86_64|aarch64] [--target <triple>]
[--no-build] [--ffmpeg-dir <dir>] [--out dist] [--no-smoke]` builds the release binary (unless
`--no-build`), fetches FFmpeg (unless `--ffmpeg-dir` names a folder `fetch-ffmpeg.sh` filled),
and lays out the AppDir:

| Path in the AppImage | From |
| --- | --- |
| `AppRun` | `packaging/linux/AppRun` (puts `usr/lib` on `LD_LIBRARY_PATH`, runs the binary) |
| `lensflow-image-editor.desktop`, `lensflow-image-editor.png`, `.DirIcon` | `packaging/linux/`, `packaging/icons/256.png` |
| `usr/bin/lensflow-image-editor` | the release build |
| `usr/bin/ffmpeg` | the pinned LGPL FFmpeg, beside the binary |
| `usr/lib/libvulkan.so.1` | the build machine's Vulkan loader (the drivers stay the system's; `LF_APPIMAGE_NO_VULKAN=1` leaves it out) |
| `usr/share/applications/`, `usr/share/icons/hicolor/<n>x<n>/apps/` | the desktop entry and `packaging/icons/<n>.png` |
| `usr/share/doc/lensflow-image-editor/` | `LICENSE`, `NOTICE`, `FFMPEG-README.txt`, `FFMPEG-COPYING.LGPLv2.1`, `FFMPEG-LICENSE.txt` |

The AI tools add nothing: ONNX Runtime and the models are downloaded, pinned, on first use
into the user's cache (`lf_ai::assets`), never into the read-only image.

It then packs the AppDir with appimagetool 1.9.1 and the type2 runtime 20251108, both
downloaded once into `target/appimage-tools/` and checked against the size and SHA-256 pinned
in the script (`--runtime-file`, so appimagetool never fetches its moving "continuous"
runtime), with `APPIMAGE_EXTRACT_AND_RUN=1` so the build machine needs no FUSE. To move to a
newer appimagetool or runtime, download the release files, take their `sha256sum` (GitHub
shows the same digest on the release page) and size, and replace the pins.

The smoke test extracts the AppImage (`--appimage-extract`), checks the layout, runs `AppRun
--version` against the workspace version and runs the bundled FFmpeg. Inside a running
AppImage `current_exe()` is `<mount>/usr/bin/lensflow-image-editor`, so `reel::candidates`
finds `usr/bin/ffmpeg` beside it; it also asks `$APPDIR` (only with `$APPIMAGE` set), for the
same two places (`usr/bin`, `usr/lib/lensflow-image-editor`). Tested by
`reel::tests::ffmpeg_is_found_inside_an_appimage`.

## FFmpeg in the installers

The highlight reels and the video tools run FFmpeg as a separate program (LGPL-2.1-or-later,
never linked). The app looks for it beside its executable first, then (Linux) in
`../lib/lensflow-image-editor/`, then in its AI folder (downloaded on first use), then (macOS)
in `/opt/homebrew/bin` and `/usr/local/bin`, then on the PATH (`lf-app/src/reel.rs`,
`locate`).

`scripts/release/fetch-ffmpeg.sh <target> <dir>` fetches the pinned build, checks its size
and SHA-256 (the same pins as `lf_ai::assets::ffmpeg`; a test compares them), and leaves
`ffmpeg[.exe]`, `FFMPEG-LICENSE.txt` and `FFMPEG-README.txt` (the LGPL source offer) in
`<dir>`. Each installer then ships them:

| Installer | Step before packaging | Where FFmpeg lands |
| --- | --- | --- |
| Windows MSI | `bash scripts/release/fetch-ffmpeg.sh windows-x64 target/release` (Git Bash on the runner) | `ffmpeg.exe` beside the exe; `main.wxs` requires `$(var.BinDir)\ffmpeg.exe` and installs `packaging/ffmpeg/FFMPEG-README.txt` and the LGPL text |
| .deb | `bash scripts/release/fetch-ffmpeg.sh linux-x64 target/release` | `/usr/lib/lensflow-image-editor/ffmpeg` (cargo-deb assets in `crates/lf-app/Cargo.toml`; not `/usr/bin`, so it never clashes with the distribution's) and the README and licence under `/usr/share/doc/lensflow-image-editor/` |
| AppImage | the same fetch (`build-appimage.sh` fetches it itself without `--ffmpeg-dir`) | `ffmpeg` in `AppDir/usr/bin/` beside the binary, and the README and `packaging/ffmpeg/COPYING.LGPLv2.1` in `AppDir/usr/share/doc/lensflow-image-editor/` |
| macOS DMG | none until a macOS pin exists (below) | then `Contents/MacOS/ffmpeg`, signed with the app's identity and hardened runtime before notarising |

`build.yml`'s build jobs run these fetch steps. `scripts/release/check-packaging.sh` (CI)
checks that `main.wxs`, the .deb and `build-appimage.sh` ship FFmpeg and its source offer, and
that `build.yml` fetches it before packaging.

## The FFmpeg mirror

BtbN deletes old dated autobuilds, so every pinned FFmpeg file is mirrored as an asset of
this repository's release `ffmpeg-8.1.4` (not an app release), together with FFmpeg's source
tarball (the LGPL offer). The app and `fetch-ffmpeg.sh` try the mirror first and BtbN second,
against the same pin.

Filling it (once per FFmpeg version, and whenever a macOS build is added):

- In Actions: run **FFmpeg** (`.github/workflows/ffmpeg.yml`) by hand with "mirror" ticked.
  It uses the workflow's own `GITHUB_TOKEN` (`contents: write`); no secret is needed.
- Or locally: `GH_TOKEN=<token with contents:write> bash scripts/release/mirror-ffmpeg.sh`
  (`--dry-run` checks and lists the files without uploading; `LF_MIRROR_REPO` changes the
  repository).

Files already on the release are kept unless `--replace` is given: a pinned macOS build must
never be replaced, since it cannot be rebuilt byte for byte. The workflow also runs weekly to
check that the mirror still serves every pinned file and warns when BtbN's release is gone.

## FFmpeg for macOS

BtbN has no macOS build, so `lf_ai::assets::ffmpeg()` is `None` there today and the app uses a
Homebrew FFmpeg (it tells the user to `brew install ffmpeg` when there is none).
`ffmpeg.yml`'s `macos` job builds FFmpeg 8.1.4 from the pinned source tarball for arm64 and
x86_64 (cross-compiled) with `--disable-gpl --disable-nonfree --disable-autodetect`,
VideoToolbox (`h264_videotoolbox`), AudioToolbox and FFmpeg's own AAC encoder, and checks that
it links only macOS's libraries. It has no libass, so the `subtitles` filter is missing: the
app then adds the reel's subtitles as an MP4 text track instead of burning them in, and says so.

To pin it:

1. Run **FFmpeg** with "mirror" ticked. The summary lists each
   `ffmpeg-n8.1.4-macos-<arm64|x64>-lgpl.tar.xz` with its size and SHA-256, and the mirror
   job uploads those exact files.
2. Paste each size and SHA-256 into `scripts/release/fetch-ffmpeg.sh` (`macos-arm64`,
   `macos-x64`) and add the matching `#[cfg(all(target_os = "macos", ...))]` arms to
   `ffmpeg()` in `crates/lf-ai/src/assets.rs`, with `url` the mirror address
   (`concat!(ffmpeg_mirror!(), "<file>")`), `mirror: None` and `Unpack::TarXz("ffmpeg")`.
3. Add the fetch step to the macOS packaging (table above).
