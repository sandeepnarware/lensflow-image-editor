# Project reference: lensflow-image-editor

Working notes for agents and contributors. Human-facing docs: `README.md` (features,
crates, parity rules) and `docs/app.md` (threads, session, preview, file locations).

## What this is

A native desktop RAW photo editor for LensFlow studios, in Rust. It reproduces the
LensFlow web editor's develop pipeline locally, signs in to a LensFlow account,
catalogues folders, and edits/exports full-resolution photos without touching the
originals. Workspace `main` is at `e2a38d5` (2026-10-27): Parts 2a, 2b, 2c-i, 2c-ii
and 2d tasks 1–2 are built; packaging tasks 3–5 are in flight.

## Workspace map

| Crate | Role | Start here |
| --- | --- | --- |
| `lf-settings` | `EditSettings`, `normalise` (only safe JSON entry point), curves, geometry, looks, shader values, groups, `lightroom/` (Lightroom `.xmp`/`.lrtemplate` reader, mapper with notes, curves, size budget). `SETTINGS_VERSION` 2, `MAX_SPOTS` 48. | `src/lib.rs`, `src/settings.rs` |
| `lf-pipeline` | Headless wgpu renderer: `Gpu`, `Renderer`, mip-chained textures, copy/gaussian/spots/develop passes, curve texture, histogram, preview draw. | `src/renderer.rs`, `src/passes/develop.rs` |
| `lf-raw` | Magic-byte kind sniffing, rawler decode, demosaic (bilinear/AHD/X-Trans/preview bin), WB + colour (or a DNG camera profile, `dcp.rs`) + highlight handling, f16 headroom, EXIF, frame cache, `lf-render` example. | `src/open.rs`, `src/develop.rs` |
| `lf-grade` | CPU maths for "Match a reference": measure, correct, calibrate (injected renderer), strength/exposure, contact sheet, `example.rs` (learn a table, vignette and grain from a Lightroom export). | `src/lib.rs` |
| `lf-merge` | CPU merging: exposure fusion (Mertens, with ghost removal), focus stacking through Laplacian pyramids, median-threshold-bitmap alignment; panoramas (`panorama.rs`: cylinder fit, NCC registration, gain and feather blending; `stitch_rows_uncropped` for Fill edges), high resolution (`superres.rs`: sub-pixel shifts, Gaussian gather at 2×). No GPU, no catalogue. | `src/lib.rs` |
| `lf-ai` | Local AI through ONNX Runtime (loaded at run time, never linked): pinned downloads (`assets.rs`), tiles, denoise and upscale (`restore.rs`), subject and sky masks (`segment.rs`), removal (`inpaint.rs`), faces and skin retouch (`faces.rs`), telling people apart (`identity.rs`), keywords (`keywords.rs`, CLIP + `data/keywords.{txt,f16}`), click-to-mask (`objects.rs`, MobileSAM), eyes/irises/lips/teeth (`features.rs`, Face Mesh V2), depth and lens blur (`depth.rs`, `lens_blur.rs`), wires against the sky (`wires.rs`, by shape: a black-hat in the sky mask, long thin pieces kept). | `src/lib.rs`, `src/assets.rs` |
| `lf-account` | Blocking reqwest/rustls LensFlow client: sign-in + 2FA, token store, entitlement gate/offline grace, desktop grade, presets sync, download link. | `src/client.rs`, `src/entitlement.rs` |
| `lf-catalog` | SQLite catalogue (bundled, WAL, schema v14), sidecars, edit history (cap 50), versions, import, thumbnails, export, presets. Never touches pixels directly. | `src/db.rs`, `src/edits.rs`, `src/export.rs` |
| `lf-fixtures` | Loads `tests/fixtures` goldens and applies the parity thresholds. | `src/lib.rs` |
| `lf-app` | The `lensflow-image-editor` binary: eframe/egui-wgpu window, lanes, session, Develop/Library UI, dialogs, the console's `grade` (`grade_cli.rs`, before any window), release plumbing. | `src/main.rs` → `src/app.rs` |

Entry points:
- Binary: `crates/lf-app/src/main.rs` → `App::new` in `src/app.rs`.
- CLI: `crates/lf-app/src/cli.rs` (`--version`, `--help`, `grade`).
- Console grade: `crates/lf-app/src/grade_cli.rs` (the dialog's fit, no window, no
  catalogue, no sign-in; sidecars or `--out` JPEG copies).
- Headless render: `cargo run --release -p lf-raw --example lf-render -- <in> <settings.json> <out.png>`.

## Commands

```bash
cargo run --release -p lf-app            # app
cargo run --release -p lf-app -- grade   # grade a folder to match a reference
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                   # includes the 228-render parity suite
bash scripts/release/check-packaging.sh  # packaging inputs, build.yml and the AppImage script
bash scripts/release/build-appimage.sh   # dist/lensflow-ImageEditor-<v>-linux-<arch>.AppImage
```

- Toolchain: stable, pinned by `rust-toolchain.toml`; edition 2024; resolver 3.
- GPU tests need a real or software adapter. Windows uses WARP; Linux CI uses lavapipe.
- GPU tests share one device per test binary via `lf_pipeline::test_support::shared_gpu`
  (`test-support` feature). Do not open extra devices in a test; device-state tests
  live alone in `crates/lf-pipeline/tests/device.rs`.
- `LF_ALLOW_FALLBACK_ADAPTER=0` forbids software adapters. `WGPU_BACKEND` selects wgpu's
  backend (CI sets `vulkan`). The app itself asks for DirectX 12 and OpenGL on Windows
  (Vulkan left out: on an old NVIDIA driver a Vulkan-enabled instance reports no OpenGL
  adapter, leaving only WARP) and for everything eframe enables elsewhere.
- If the driver crashes locally: `cargo test --workspace -- --test-threads=1`.
- RAW corpus (`tests/raw-samples/files/`, ~88 MB, git-ignored): fetch with
  `scripts/fetch-raw-samples.ps1` (or `.sh`). Missing files make corpus tests skip.
- Windows release links the CRT statically (`.cargo/config.toml`).
- `panic = "unwind"` is required in every profile: `lf-raw` catches rawler panics and
  `lf-catalog` catches worker panics.

## Invariants to preserve

1. **Parity gate.** 6 sources × 38 cases in `tests/fixtures`; each render must match per
   channel: mean < 1/255, p99.9 < 4/255, max ≤ 16/255. `identity` must be bit-exact.
   `manifest.json` is a verbatim web-repo copy; thresholds are constants in `lf-fixtures`.
   Output sizes must match exactly. 8-bit inputs keep the 8-bit path; RAW has no golden.
2. **Headroom rule.** RAW stays unclamped f16 (above 1.0) until the develop pass; default
   profile `camera`, highlights `reconstruct`. `linear`/`clip` are opt-in. Never clamp
   early on the float path.
3. **Never modify a source photo.** Edits go to the catalogue and `<photo>.lensflow.json`
   sidecars; exports go to new files. Exports refuse paths that collide with catalogued
   photos or sidecars, even with overwrite.
4. **Catalogue/sidecar conflict:** newer `updated_at` wins. A sidecar must be strictly
   newer to replace the catalogue; adopting one restarts undo history. Unknown sidecar
   keys are preserved. Writes are atomic; invalid sidecars are never overwritten.
5. **One GPU device.** The app wraps eframe's device once (`Gpu::from_device`); preview,
   thumbnails, export and matching share it. Per-call wgpu error scopes make errors
   attributable; a lost device shows a banner and offers restart, never panics.
6. **No slow work on the UI thread.** `Jobs` has one serial worker per lane:
   `Account`, `Open`, `Io`, `Query`, `Long`. Late messages carry a generation/ticket and
   stale answers are dropped. Each catalogue job opens its own connection.
7. **Account/entitlement.** Gate checks at launch, every 4 h, before AI, and on demand.
   Offline trust lasts 7 days from `checked_at`; clock skew > 5 min future is expired.
   Definite answers clear the cache. Read-only allows local editing and disk export but
   not AI or preset sync. Unknown standings are read-only, never locked.
8. **Forward compatibility.** Higher catalogue schema → `NewerSchema`, refuse untouched.
   Unknown prefs fields are ignored; unknown sidecar keys round-trip.
9. **User-facing strings are constants** (`session.rs`, `app.rs`, `library/mod.rs`, ...),
   and errors carry ready-to-show messages.

## App architecture (see `docs/app.md` for detail)

- `session.rs` is a pure, window-free state machine: `SigningIn → ChoosingStudio →
  Active | UpdateRequired | Locked | NoPermission`; a 401 anywhere returns to sign-in.
  `session_flow.rs` runs calls on the `Account` lane and owns generations.
- `library/` owns catalogue root, folders, grid, filmstrip, selection; `develop/` owns the
  open photo, panels, crop and spots tools, preview texture, history/sidecar debounce.
- The grid's marquee box lives in `library/grid.rs` (`Marquee`, `cells_in`, `follow_marquee`)
  with its state in `Library::marquee`; it is followed before the cells paint so the
  highlight is in step with the pointer, and a drag that starts in the empty space draws one
  too (the backdrop is made before the cells, so the cells stay on top).
- `grade_cli.rs` is the console's "Match a reference…": it runs from `cli::answer` before any
  window, opens its own device (`gpu::headless`), fits with `match_reference`'s own steps and
  writes sidecars (or `--out` JPEG copies). It never touches a photo and never replaces a
  damaged sidecar.
- `develop::preview` renders straight into an `Rgba8Unorm` canvas registered with
  egui-wgpu; no readback while editing. Histogram is throttled to 200 ms.
- The ribbon (`menu.rs`: tabs, groups, large buttons) and keys are the same
  `shortcuts::Action`s; `MAP` is read once per frame.
- `on_exit` order: commit gesture → stop export/batch/import/match → lanes drain (≤10 s)
  → clean export temps → write sidecars → save prefs → release instance lock → hand off
  installer/restart.

## File locations

`ProjectDirs::from("in", "lensflow", "lensflow-ImageEditor")`:

- Config: `prefs.json`, `instance.lock`, `window.ron`, `entitlement.json`
  (`entitlement-dev.json` for dev).
- Data: `logs/app.log` (5 MB, 3 rotated).
- Cache: `frames/` (LFF1, 4 GB default), `updates/`.
- Catalogue: `<root>/.lensflow/catalog.sqlite`; sidecars beside photos.
- Token: OS keychain, else an encrypted `token-<hash>` + `token-salt` in config.

## Current state and roadmap

- Shipped in 0.1.1: the DirectX 12 + OpenGL backend pair on Windows, the preview gutter.
- In 0.2.0 (version set, not yet released): the console's `grade` (`crates/lf-app/src/grade_cli.rs`) and the
  grid's marquee multi-select (`library/grid.rs`, `library/selection.rs`), and culling:
  flags, stars and colour labels (`lf_catalog::cull`, `library/cull.rs`, `library/cull_ui.rs`).
  Metadata and search: title, caption, creator, copyright, keywords (`lf_catalog::meta`,
  schema v7, XMP in JPEG exports via `exif_embed::xmp_segment`; `library/meta_ui.rs`,
  `Filter::text`).
  Albums and smart albums: `lf_catalog::albums` (schema v8, `Rule` as JSON), `library/albums_ui.rs`,
  `dialogs/album.rs`, `Action::{NewAlbum, NewSmartAlbum, AddToAlbum, RemoveFromAlbum}`.
  Tethering was dropped (2026-10-28): it needs camera makers' SDKs.
  Compare (`C`): `library/compare.rs` (render on `Open`, `Msg::CompareRendered`, shared zoom).
  Show clipping (`J`): `DrawOptions::clipping` → `clip_warn` in `develop.wgsl` (preview only).
  Colour spaces + soft proof (`S`): `lf_catalog::colour` (lcms2), `ExportSpec::space`, `lut::SOFT_PROOF`, `DrawOptions::proof`.
  WB presets: `shader_values::{WB_PRESETS, kelvin_wb}`, `lf_raw::open::as_shot_kelvin`.
  Healing strokes: `lf_settings::heal` (`desktop.heal`), dabs through `spots::run_dabs`, the spot tool's Brush.
  Upright: `develop::upright` (Hough lines), `lf_settings::upright::fit`, the Lens section's buttons.
  Map: `library/map.rs` (OSM tiles), `lf_catalog::places` (schema v9 GPS), `ExifSummary::gps`.
  Lens profiles: `lens_profiles.rs` (lensfun, `assets::LENSFUN`), the Lens section's button.
  Export presets (`dialogs/export_presets.rs`, `prefs.export_presets`) and the `{title}` file-name token.
  Mask ranges: `lf_settings::masks::Range` (brightness or colour), `range_weight` in `develop.wgsl`.
  AI tools: `lf-ai`, `ai_job.rs`, `dialogs/ai.rs`, `library/ai_ui.rs` (AI tab: Denoise, Upscale, Remove objects with `dialogs/remove.rs`, Retouch, Remove background).
  Assisted culling: `lf_ai::cull` (sharpness bands, eye model), `lf_catalog::scores` (schema v10),
  `AiTool::Cull` in `ai_job.rs`, `ReviewFilter` and `Sort::Sharpness` in `library/cull.rs`.
  Stacks + auto-stack: `lf_catalog::stacks` (schema v11, dhash fingerprints, `group`), `stack_job.rs`,
  `library/stacks_ui.rs`, `dialogs/auto_stack.rs`, `Action::{Stack, Unstack, ToggleStack, AutoStack}`.
  People: `lf_ai::identity` (SFace on YuNet faces aligned to the ArcFace template), `lf_catalog::people`
  (schema v12: `people`, `faces`, `face_scans`; `regroup_faces`, groups keyed by their first face),
  `AiTool::FindPeople`, `library/people_ui.rs` (sidebar People, `Msg::{People, PersonPhotos, PeopleChanged}`),
  `Action::FindPeople`; `PhotoRow::people` makes names searchable.
  AI keywords: `lf_ai::keywords` (CLIP image model; the word list's text embeddings are made offline by
  `scripts/keywords/embed.py` into `crates/lf-ai/data/keywords.f16`), `lf_catalog::tags` (schema v13:
  `ai_keywords`, `tag_scans`; never in sidecars or XMP), `PhotoRow::ai_keywords` (searched),
  `AiTool::FindKeywords`, `Action::FindKeywords`, the Metadata panel's "Suggested by AI".
  Object masks: `lf_ai::objects` (MobileSAM encoder + multi-mask decoder), `AiTool::ObjectMask { u, v }`,
  the Masks tool's "Select object" (`MaskTool::{picking_object, object_request}`, click mapped by `SpotMap::uv`);
  `objects::{embed, decode, Embedding}` split encoder and decoder so the painting dialog's "Click an object"
  (`RemoveDialog::{clicking, click, object_found}`, `Msg::ObjectSelected`) encodes the picture once.
  Face-part masks: `Target::{Eyes, Irises, Lips, Teeth}` (`Target::face_part`) go to `lf_ai::features`
  (YuNet face → rotated 256 px ROI → MediaPipe's 478 landmarks → filled outlines). The models test
  `a_faces_eyes_are_above_its_lips` needs `LF_AI_FACE_PHOTO` (a real face; the fixtures have none).
  Cloud AI (credits, through the LensFlow server only): `lf_account::ai_cloud` (tools, quote, multipart
  submit, poll, unauthenticated signed download, `idempotency_key`; typed `AccountError::{AiCredits,
  AiDailyCap, AiUnavailable, AiDisabled, AiRejected, ResultExpired}`), `Decision::cloud_ai_allowed` (active,
  checked < 4 h), `lf_catalog::cloud_jobs` (schema v14, resumable batches: submitted jobs are polled, never
  resent), `lf_ai::composite` (crop + 15 % margin, longest side 2048, feathered composite that leaves pixels
  outside the mask bit-identical, expand canvas, seam-blended upscale tiles), `cloud_job.rs` (Long lane, 3 in
  flight, pause/stop, retry with a new key, `<stem>_ai-<tool>.tif` beside the original), `reel.rs` (FFmpeg
  subprocess: beats, cuts, subtitles (a text track when FFmpeg lacks libass), MP4; `reel::candidates` the
  lookup order; `lf_ai::assets::ffmpeg` pins LGPL builds, `Asset::mirror` tried before `url`, mirror
  `FFMPEG_MIRROR` = this repo's release `ffmpeg-8.1.4`; the AppImage's `usr/bin/ffmpeg` is found beside the
  binary or through `$APPDIR`; `scripts/release/{fetch,mirror}-ffmpeg.sh`,
  `.github/workflows/ffmpeg.yml` (macOS LGPL build, mirror upload, weekly check), `packaging/ffmpeg/`
  (source offer + LGPL text, shipped by `main.wxs` and the .deb), `docs/release.md`; macOS has no pin yet),
  `dialogs/cloud_ai.rs`, `library/cloud_ui.rs`, `Action::Cloud*` and `Action::HighlightReel` (AI → Cloud
  (credits)); prefs `cloud_ai_off`, `cloud_privacy_seen`. Crop tool "Extend canvas (AI)" (`CropTool::extend`,
  `crop::{extend_drag, margins}`) → "Fill with AI" → `Develop::take_expand_request` → `CloudDialog::drawn_canvas`,
  `Request::canvas`, `composite::expand_canvas_by`.
  AI masks: `Shape::Image` (RLE + base64 coverage; subject, sky, people, face/body skin, hair, clothes via `lf_ai::segment::Target`) in `lf_settings::masks`, drawn into the brush layers; `ai_job::mask`.
  LUT looks: `lf_settings::lut` (`.cube` parser, `desktop.lut`), `lf_pipeline::lut` (process-wide
  registry, 3D texture at bindings 15–16, `lut_amount` uniform), `luts.rs` (`.lensflow/luts/`).
  Merge to HDR: `lf-merge` (align + fuse), `merge_job.rs` (16-bit TIFF beside the first frame),
  `dialogs/merge.rs`, `library/merge_ui.rs`, `Action::MergeHdr` (`Ctrl+H`). Panorama: `lf_merge::panorama`,
  `MergeKind::Panorama`, `Action::MergePanorama` (`Ctrl+M`).
  Lens blur: `lf_ai::depth` (Depth Anything V2 Small; only Small is Apache-2.0), `lf_ai::lens_blur` (auto focus,
  circle of confusion, weighted disc layers in linear light, big radii blurred small), `AiTool::LensBlur`
  (`<name>-LensBlur.tif`), `Action::AiLensBlur` (AI → Enhance).
  Guided Upright: `lf_settings::upright::guided` (uncapped, mode from the guides drawn: `Mode::Horizontal` for
  level guides only), the `Guided` tool (`ToolKind::Guided`, `GuidedTool`: guides in the photo as shot,
  `apply_guides` after each one; up to four).
  Batch rename: `lf_catalog::rename` (`plan` refuses taken names, `run` moves photos and sidecars through
  temporary names with undo, then paths in one transaction via placeholders), `dialogs/rename.rs`,
  `Action::RenamePhotos` (Library mode; Develop closes and the sidecar saver flushes first), `Msg::Renamed`.
  Auto-sync: `sync.rs` (key-level `changes`/`apply`, never crop, turn, spots, heal or masks), captured in
  `Develop::run_edit` (commits and resets, not undo), sent by `Library::auto_sync` on `Long` through
  `batch::run` with `Recipe::Sync` (`Msg::Synced`); `prefs.auto_sync`, `Action::AutoSync`, Develop's checkbox.
  Film negative: `lf_settings::negative` (`desktop.negative`: base and per-channel dmax, `measure` from the
  sample), `neg_base`/`neg_dmax` uniforms, first step in `fs_develop`, `panels/negative.rs`.
  Colour calibration: `lf_settings::calibration` (`desktop.calibration`; primaries matrix keeping white, shadows
  tint), `calib`/`calib_tint` uniforms and `calibrate` in `develop.wgsl` (off when neutral), `panels/calibration.rs`.
  Camera profiles: `lf_raw::dcp` (DCP parser, registry by `lf_settings::dcp_id`, forward matrix → ProPhoto →
  HueSatMap → LookTable → tone curve → sRGB), `DevelopSettings::{dcp, dcp_name, set_dcp}` (`desktop.develop.dcp`),
  `profiles.rs` (`.lensflow/profiles/`), the RAW section's "Camera profile" and "Import .dcp…" (`Msg::DcpImported`);
  the frame cache key hashes the profile's bytes. None ship; `LF_DCP_DIR` runs real ones in `lf-raw/tests/develop.rs`.
  Lightroom presets: imported, not copied exactly. `lf_settings::lightroom` (`read.rs`, `map.rs` -> `Mapped {preset, notes}`,
  `curve.rs`, `budget.rs`: `fit_budget`/`desktop_fits`; `desktop.lightroom` makes a preset apply Lightroom's way, only what it
  carries, in `looks.rs`), embedded colour tables (`lf_settings::lut::{encode_table, decode_table, embedded_name}`,
  `lf_pipeline::lut::pin`, `luts::{ensure_embedded, write_embedded}`), `lf-app/src/lightroom/{gather, import, example_job}`,
  `dialogs/lr_import.rs` and `dialogs/lr_example.rs`, `Action::{ImportLrPresets, MatchLrExample}` (ribbon Develop -> Presets).
  "Match a Lightroom example": `lf_grade::example::fit` (colour table, vignette, grain from an original and Lightroom's export;
  `Fit::{delta_e_mean, delta_e_p95, aligned, residual}`). Copy/paste carries the desktop groups (`groups.rs`
  `COPY_DEFAULT_GROUPS`). The server takes at most 2,000 presets. Embedded `crs:RGBTable`/`LookTable` profiles are reported, not decoded.
  `LF_LR_SAMPLES` (a folder of subfolders with `original.*`, `export.*`, optional `preset.xmp`/`.lrtemplate`) runs real pairs in
  `lf-app/tests/lightroom_samples.rs` (mean dE < 5; unset: skipped). Still unverified against Lightroom, for those samples to
  check: the horizontal perspective sign, the point-colour scale, the mask sub-type numbering.
  Preset Amount: `lf_settings::amount::blend` (0–200 %), `develop::extras::Applied` (the look or preset
  applied last; one history step per drag).
  Adaptive presets: `lf_settings::adaptive` (`desktop.adaptiveMasks` in the preset JSON), `extras::AdaptiveQueue`,
  `Develop::{queue_adaptive, take_ai_mask_request(busy), ai_job_ended}`.
  Edit in external editor: `edit_in.rs`, `library/edit_in_ui.rs`, `prefs.external_editor`.
  Print to PDF: `lf_catalog::print` (hand-written PDF, JPEGs as DCTDecode), `print_job.rs`,
  `dialogs/print.rs`, `library/print_ui.rs`.
  Import from card: copy, rename, backup, suspected duplicates (`lf_catalog::ingest`,
  `dialogs/ingest.rs`, `library/ingest_ui.rs`, `Action::ImportFromCard`).
  Export to a gallery: `lf_account::galleries` (upload sessions, chunked or direct), `gallery_job.rs`,
  `dialogs/gallery_export.rs`, `library/gallery_ui.rs`; gated by `SessionFlow::gallery_link`.
  Lens corrections: distortion, lens vignetting, CA, keystone, desktop-only in `desktop.lens`
  (`lf_settings::lens`, `lens_to_source` in `develop.wgsl`, `SpotMap::through_lens`).
  Masks: linear, radial and brush local adjustments, desktop-only in `desktop.masks`
  (`lf_settings::masks`, `develop/tools/masks.rs`, `mask_weight` in `develop.wgsl`; brush
  coverage from `lf_pipeline::brush`, bindings 13–14).
  Export finishing: sharpening, watermark, sRGB profile, WebP, EXIF in PNG/WebP
  (`lf_catalog::finish`). White balance eyedropper, Auto WB and Auto tone (`develop/auto.rs`, `ToolKind::WhiteBalance`,
  `lf_settings::shader_values::{wb_gains, neutral_wb}`).
- Feature gaps against Lightroom, Capture One, DxO and Luminar, with a recommended order:
  `docs/competitor-analysis.md`.
- Part 2d plan: `docs/plans/2026-10-26-packaging-and-release.md`; progress ledger in
  `.superpowers/sdd/2026-10-26-packaging-and-release/progress.md`.
- Merged: Task 1 app release plumbing (PR #59), Task 2 packaging inputs (PR #58).
- Task 3, release build: `.github/workflows/build.yml` (tag `v<version>` = the workspace version,
  or by hand): tests (parity suite skipped by name; `ci.yml` runs it), Windows x64/arm64 MSI (WiX
  4.0.6, FFmpeg fetched into BinDir, smoke from `msiexec /a`, optional signing with
  `WINDOWS_CERT_PFX_BASE64`/`WINDOWS_CERT_PASSWORD`), Linux x86_64/aarch64 .deb (cargo-deb 3.8.0)
  + AppImage (`scripts/release/build-appimage.sh`: AppDir with `usr/bin/ffmpeg` beside the binary,
  `libvulkan.so.1`, licences; appimagetool 1.9.1 + runtime 20251108 pinned by SHA-256; smoke
  `--version`), all attached to a draft GitHub release with `GITHUB_TOKEN`. arm64 legs may fail
  without blocking. No macOS job yet (commented stub: no .app/DMG assembly, no FFmpeg pin). Not
  present: `scripts/release/{set-version,check-runtime-libs}.*` (the version is checked, not
  written). Runbook: `docs/release.md`.
- Tasks 4 (publish to Azure/lensflow.in) and 5 (owner runbook) pending; CI is
  `.github/workflows/ci.yml`, plus `ffmpeg.yml` (FFmpeg mirror and macOS build) and `build.yml`.
- `.superpowers/` holds SDD briefs/reports/diffs; it is process documentation, not app code.
- `target/`, `tests/raw-samples/files/` are git-ignored.

## Conventions

- Extensive `//!` module docs and `///` item docs explaining *why*; follow that style.
- `thiserror` with human-readable `#[error(...)]` messages; avoid `unwrap` on I/O paths.
- Keep platform-specific code behind `cfg`; Linux folder pickers use the XDG portal.
- Tests live in each crate's `tests/` and as `#[cfg(test)]` unit tests; use fakes/injected
  renderers (see `lf-grade`) rather than real network or GPU where possible.
- Do not commit secrets; signing material and tokens are env/CI-only.
- License is Apache-2.0; new dependencies must be compatible (see `NOTICE`).

## Known gaps / gotchas

- egui panics on a glyph none of its fonts has: `lf-app/tests/glyphs.rs` checks every non-ASCII
  character in `lf-app/src` string literals (use ASCII or a glyph it accepts).
- HEIC opens through the system decoder (Windows: the HEIF and HEVC extensions; macOS: sips; Linux: heif-dec); AVIF input unsupported. rawler 0.8 gaps: Nikon HE/HE* NEF, DNG 1.7 JPEG XL, some
  Sony ARW / Phase One IIQ.
- HDR JPEG exports (`Format::JpegHdr`, `lf_catalog::ultrahdr`) are Ultra HDR: the SDR JPEG, then a one-channel
  gain map JPEG at half size; the primary has `hdrgm:Version` + a GContainer directory in XMP and an MPF APP2
  index. The HDR rendition is a second render 2 EV darker brought back up, applied only above 0.75 brightness
  (the develop pass clamps to 0..1, so there is no true HDR edit). Checked by our reader and Pillow's MPO parser,
  not yet on an HDR screen.
- JPEG XL exports (`Format::Jxl { sixteen }`, `export::jxl`) are lossless modular files from
  zune-jpegxl (it has no lossy mode), sRGB by the header's default, with no EXIF or XMP.
- DNG exports (`containers::dng16`) are linear DNG 1.4 (`LinearRaw`, the sRGB matrix as ColorMatrix1, D65, neutral 1,1,1), sRGB only.
- TIFF exports carry baseline tags and XMP but no EXIF IFD; AVIF carries no EXIF or XMP. WebP is lossless or
  lossy. Exports are sRGB unless Display P3, Adobe RGB or an RGB ICC profile is chosen (AVIF: sRGB only).
- Float (RAW) intermediate renders are not bit-identical to 8-bit; five sharpen/detail
  cases exceed the parity gate — intentional, the gate covers the 8-bit path.
- The OpenGL backend is the app's hardware path on Windows, and it is not bit-identical to
  DirectX 12 (measured on an NVIDIA Kepler driver, `WGPU_BACKEND=dx12,gl`): nine
  sharpen/detail/blur cases drift past the p99.9 gate — `landscape__sharpen-min` reaches
  max 14/255 — while `identity` and the spots cases stay exact. The gate is enforced with
  the default adapter (`lf-pipeline/tests/parity.rs`), not on every backend.
- `tests/fixtures` must be replaced wholesale, never merged.
- Windows software adapter (WARP) crashes if a process opens several GPU devices.
