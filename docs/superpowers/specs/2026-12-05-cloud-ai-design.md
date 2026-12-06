# Cloud AI in lensflow-ImageEditor (generative editing on AI credits)

Date: 2026-12-05 · Size: large (phased) · Server side:
`photo-studio-management/docs/superpowers/specs/2026-12-05-cloudflare-ai-credits-and-media-design.md`

## Why

LensFlow moves all of its AI to Cloudflare and sells it as **AI credits**
(₹ wallet per studio, 20% margin guaranteed on the server). The web app can
edit photos already uploaded to a gallery, but heavy work belongs on the
photographer's own computer. There the full-resolution RAW is at hand, the
GPU is free, batches of hundreds of photos don't fight shared hosting's 30s
limit, and nothing is uploaded except what the model needs.

The editor already does a lot of AI **on the computer, for free** (`lf-ai`
on ONNX Runtime): denoise and upscale, subject, sky, background and people
masks, click-to-mask, removal, faces and skin retouch, eyes, lips and teeth,
depth and lens blur, wires, keywords, culling. Cloud AI must **add** to that,
not replace it.

## Goals

1. **Local first, cloud for what can't run locally.** Everything `lf-ai` does
   today stays free and offline. Cloud AI adds generative editing: prompt
   edits, generative fill and expand, background replacement, creative images
   from references, and studio-grade upscaling for big prints. Video comes
   later.
2. **Local precision, cloud generation.** Masks are made locally (brush,
   MobileSAM click, subject, sky, people). Only the area being changed is
   sent, cropped with some margin. The result is composited back onto the
   full-resolution render, so the rest of the photo keeps its RAW quality,
   untouched.
3. **Price before every run**, in credits, from the server's live price list.
   For batches: the total, the balance after, and a confirmation above 100
   credits.
4. **Batches that survive.** Hundreds of photos, 2–4 jobs at a time, pause,
   resume after quit or a crash, retry failed photos, with no double charge.
5. **Never touch a source photo.** Results are new files beside the original
   (the `ai_job` naming: `<stem>_ai-<tool>.tif`) and catalogue versions, like
   the local AI tools today.

## Non-goals

- No Cloudflare key in the app, ever. All cloud calls go through the LensFlow
  server, which holds credits and talks to Cloudflare.
- No uploading RAW files. Only rendered JPEG/PNG crops at the model's size.
- No timeline video editor. Video is limited to AI clips, the video tools (upscale, edit,
  subtitles) and highlight reels (phase 4), built with a bundled LGPL FFmpeg run as a
  separate program. This replaces the original design's "no video editing" non-goal for
  these uses only.

## Anti-goals

- A cloud call for something `lf-ai` already does well locally, unless the
  user picks the "Cloud quality" option and sees its price.
- Spending without showing the price first (the existing rule, kept).
- A result that changes pixels outside the mask, for fill and replace tools.

---

## Features

| Tool | Local part (free) | Cloud part (credits) | Model on the server |
|---|---|---|---|
| **Prompt edit** ("make the sky golden hour", "remove the exit sign") | Render at model size; optional mask to limit the area | Edit | FLUX.2 [klein] 9B; Kontext Pro for hard edits |
| **Generative fill** (remove or replace with new content) | Brush / click mask, crop around it | Fill the masked area | FLUX Fill Pro |
| **Generative expand** (portrait → album spread, 3:2 → 16:9) | Work out the new canvas from the crop tool | Outpaint the new edges | FLUX Fill Pro |
| **Background replace** | Subject mask (existing `segment.rs`) | New background from a prompt or a studio backdrop preset; relit edge blend done locally | FLUX.2 / Seedream |
| **Creative from references** (album cover, save-the-date, poster) | Pick up to 10 catalogue photos | Generate | Seedream 5 / FLUX.2 [dev] |
| **Cloud upscale** (canvas prints, 4×–6×) | Tile plan and seam blend | Upscale tiles | Topaz Gigapixel |
| **Cloud removal / retouch "quality"** | Same mask as the local tool | Used only when the user picks Cloud quality | FLUX Fill Pro / FLUX.2 |
| **Match a reference** | Unchanged (calibration stays local) | The AI proposal step, now priced in credits | Workers AI vision model |
| **Video (phase 4)** | Choose photos and music, stitch, beat-match, subtitles, export (bundled ffmpeg) | Image-to-video clips, upscaling | Kling / Seedance / Wan, Topaz |

### How a cloud edit runs

1. The user picks a tool, photos and, if needed, a mask or prompt. The dialog
   asks the server for a **quote** (`POST /api/ai/quote`) and shows the
   credits before anything runs; above 100 credits it asks to confirm.
2. `lf-app` renders each photo with its current edits (`ai_job::render_at`)
   at the model's input size. For mask tools it renders a crop around the mask
   plus 15% margin.
3. **Submit** (`POST /api/ai/jobs`, multipart: `image` JPEG/PNG up to 30 MB, `mask` PNG,
   `refs[]`, `video` up to 100 MB, `audio` up to 25 MB, prompt, tool, model,
   width/height/seconds/minutes/scale, `idempotency_key` up to 80 characters). The server holds credits, calls Cloudflare and
   answers within seconds: done with a result URL, or running with a job id.
4. **Poll** (`GET /api/ai/jobs/{id}`) every 3s for images and every 15s
   for video, until done or failed. Failed jobs are released on the server and
   cost nothing.
5. **Download** the result (`result_url` is signed, needs no token and expires after
   30 min; an expired link means asking for the job again). For mask tools, scale it back and composite inside
   the feathered mask only, at full resolution over the rendered photo. Then
   write a 16-bit TIFF and add it as a version in the catalogue.
6. The new balance comes back with every answer and shows in the status bar.

The `idempotency_key` (per photo × tool × settings hash) means a retry after
a lost connection never charges twice. The server returns the first job (status 200).
"Retry failed" bumps the key's attempt number, since the same key would return the
failed job.

In the client the paths are relative to the API base (`ai/tools`, `ai/quote`, `ai/jobs`,
`ai/jobs/{id}`), since `Client`'s base already ends in `/api/`.

### Batches

- A new catalogue table `cloud_jobs` (schema v14): photo, tool, params hash,
  idempotency key, server job id, status, credits, output path. Batches resume
  from it after a restart. Jobs already submitted are polled, not resent.
- Runs on the `Long` lane with 2–4 requests in flight (server-limited), with
  pause and stop. Stop never cancels a job the server has already started (it
  is charged), and the dialog says so.
- The progress shows photos done, credits spent, credits held, and failed
  photos with "Retry failed".

### Account and entitlement

- `GET /api/desktop/entitlement` gains `ai.balance_paise`, `ai.free_paise` and
  `ai.paid_paise` (1 credit = ₹1 = 100 paise; credits show with up to 2 decimals). `ai.remaining` (request count) stays for older app
  versions until `min_version` passes this release.
- `GET /api/ai/tools`: the tools, each with its `inputs` (a `?` suffix is optional),
  `prompt` need, `composite`, `max_refs`, `seconds`, `available` and `models` (with
  `typical_paise`). Tools not available show greyed, "Not available yet". There is no
  separate price list: `quote` is the price.
- Errors are typed `AccountError`s with ready-to-show messages: 402 `ai_credits`
  (`needed_paise`, `balance_paise`; offers Buy credits), 429 `ai_daily_cap`, 503
  `ai_tool_unavailable` / `ai_unavailable`, 403 `ai_disabled`, 422 validation /
  `ai_rejected`.
- A **Buy credits** button opens `{server}/settings/subscription#ai-credits` in the
  browser (no payment inside the app).
- Gate rules unchanged: cloud AI needs an active standing and a check younger
  than 4 h. Read-only or offline standings keep local AI working, but not
  cloud AI.

### Privacy

The first cloud use shows a one-time notice: the rendered crop (never the
RAW) is sent to LensFlow and processed by Cloudflare and the model's maker.
It is not kept after the result is delivered (server rule: inputs deleted
after 24 h). A preference can turn cloud AI off for the whole app.

## Code map

- `lf-account`: new `ai_cloud.rs` (tools, quote, submit, poll, download, idempotency
  keys), typed errors such as `AiCredits{needed_paise, balance_paise}`, and new
  entitlement fields.
- `lf-app`: `cloud_job.rs` (batch runner, beside `ai_job.rs`),
  `dialogs/cloud_ai.rs` (tool, prompt, price, confirm), compositing in a new
  `lf-ai/src/composite.rs` (feathered mask blend, tile seams for upscale).
  Ribbon: an **AI** tab grouping Local (free) and Cloud (credits).
  `reel.rs` (FFmpeg as a subprocess: audio extraction, beat detection, beat-matched
  cuts, burned-in subtitles, MP4). FFmpeg is pinned like ONNX Runtime in
  `lf-ai/src/assets.rs` (`assets::ffmpeg`, LGPL builds) and fetched for installers by
  `scripts/release/fetch-ffmpeg.sh`.
- `lf-catalog`: schema v14 `cloud_jobs`.

## Phases

1. **Plumbing.** Entitlement fields, tools, quote, submit, poll, credits in
   the status bar, Match a reference moved to credits. (Needs server phase 1.)
2. **Generative fill, prompt edit, background replace** on one photo, then
   batches with resume.
3. **Generative expand, cloud upscale, creative from references.**
4. **Video:** AI clips from photos (`video_motion`, `video_save_the_date`), video
   upscale and edit, subtitles (audio extracted locally), and highlight reels
   (photos and music, clips, beat-matched cuts, optional burned-in subtitles, MP4)
   stitched locally with a bundled LGPL FFmpeg build. Removes "video editing" from the
   original design's non-goals, for AI clips and reels only.

## Testing

- `lf-account` against a mock server (recorded JSON), including 402
  `ai_credits`, a same-key replay answered with 200, and retries.
- Compositing: pixels outside the mask are bit-identical to the input render.
- Batch resume: kill mid-batch, restart, no job submitted twice.
- Parity suite untouched (cloud tools never change `EditSettings` rendering).
