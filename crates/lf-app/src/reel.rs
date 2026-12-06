//! Highlight reels and the video tools' local work, through FFmpeg run as a separate program
//! (the LGPL build, never linked; see `NOTICE`): the sound taken out of a video for
//! subtitles, the music's beats found, the AI clips cut on those beats and joined, the
//! subtitles burned in if wanted, and the reel written as an MP4.
//!
//! FFmpeg is looked for beside the app (an installer ships it, `scripts/release/fetch-ffmpeg.sh`;
//! the .deb puts it in `/usr/lib/lensflow-image-editor`, the AppImage in `usr/bin` beside the
//! binary, also found through the AppImage's own `$APPDIR`), then in the AI folder (downloaded on
//! first use, pinned by SHA-256 like ONNX Runtime: [`lf_ai::assets::ffmpeg`]), then, on macOS,
//! where Homebrew puts it (an app started from the Finder does not see the shell's PATH),
//! then on the PATH. macOS has no pinned build yet, so there the photographer installs one.
//!
//! Subtitles are burned in with FFmpeg's `subtitles` filter, which needs libass (the pinned
//! Windows and Linux builds have it). An FFmpeg without it (the macOS build LensFlow makes,
//! VideoToolbox and no outside libraries) gets them as a subtitle track instead, which
//! players show when it is turned on.
//!
//! Beats come from the music itself: its loudness rising frame by frame (onsets), the
//! steadiest spacing of those (the tempo, 60–180 beats a minute) and where the beats fall.
//! Each clip is shown for a whole number of beats, as near its own length as fits, so every
//! cut lands on a beat.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

#[cfg(not(target_os = "macos"))]
pub const NO_FFMPEG: &str = "The video tools need FFmpeg, which could not be found or downloaded. Try again with an internet connection.";
#[cfg(target_os = "macos")]
pub const NO_FFMPEG: &str = "The video tools need FFmpeg. Install it (with Homebrew: brew install ffmpeg, or from ffmpeg.org), then try again.";
/// Said after a reel whose FFmpeg could not burn the subtitles in.
pub const SOFT_SUBTITLES: &str = "This FFmpeg cannot burn subtitles into the picture, so they were added as a subtitle track: turn it on in the video player.";
pub const FFMPEG_FAILED: &str = "FFmpeg could not make the video.";

/// The reel's frame and rate.
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const FPS: u32 = 30;
/// The sample rate the music is read at for its beats.
pub const BEAT_RATE: u32 = 11_025;
const HOP: usize = 512;

fn program_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Where FFmpeg is: beside the app, in the AI folder `ai_dir`, where Homebrew puts it
/// (macOS), or on the PATH.
pub fn locate(ai_dir: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    candidates(exe.as_deref(), appimage_dir().as_deref(), ai_dir)
        .into_iter()
        .find(|p| p.is_file())
        .or_else(on_path)
}

/// The mounted AppImage's root while the app runs from one (Linux): the AppImage runtime sets
/// `$APPDIR` and `$APPIMAGE` for the process it starts. Both are asked for, so a stray
/// `$APPDIR` left in a shell does not count.
fn appimage_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::env::var_os("APPIMAGE").filter(|a| !a.is_empty())?;
    std::env::var_os("APPDIR")
        .filter(|a| !a.is_empty())
        .map(PathBuf::from)
}

/// The places [`locate`] tries before the PATH, in order, for the app at `exe` (run from the
/// AppImage mounted at `appdir`, if it is one).
pub fn candidates(exe: Option<&Path>, appdir: Option<&Path>, ai_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = exe.and_then(Path::parent) {
        out.push(dir.join(program_name()));
        // The .deb: /usr/bin/lensflow-image-editor and /usr/lib/lensflow-image-editor/ffmpeg.
        if cfg!(target_os = "linux") {
            out.push(
                dir.join("../lib/lensflow-image-editor")
                    .join(program_name()),
            );
        }
    }
    // The AppImage (scripts/release/build-appimage.sh) puts FFmpeg in usr/bin beside the
    // binary, which the lines above find through the mount; its root is asked too, in case
    // the executable's path could not be read.
    if let Some(root) = appdir.filter(|_| cfg!(target_os = "linux")) {
        for p in [
            root.join("usr/bin").join(program_name()),
            root.join("usr/lib/lensflow-image-editor")
                .join(program_name()),
        ] {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    if let Some(a) = lf_ai::assets::ffmpeg().filter(|a| lf_ai::assets::present(ai_dir, a)) {
        out.push(lf_ai::assets::path(ai_dir, &a));
    }
    if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/opt/homebrew/bin/ffmpeg"));
        out.push(PathBuf::from("/usr/local/bin/ffmpeg"));
    }
    out
}

fn on_path() -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join(program_name()))
        .find(|p| p.is_file())
}

/// FFmpeg, downloaded into `ai_dir` first when there is none (`progress(done, total)` in
/// bytes).
pub fn ensure(
    ai_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    stop: &AtomicBool,
) -> Result<PathBuf, String> {
    if let Some(found) = locate(ai_dir) {
        return Ok(found);
    }
    let asset = lf_ai::assets::ffmpeg().ok_or_else(|| NO_FFMPEG.to_owned())?;
    lf_ai::assets::ensure(ai_dir, &asset, progress, stop).map_err(|e| e.to_string())
}

/// What FFmpeg still has to download (bytes; 0 when one is at hand).
pub fn to_download(ai_dir: &Path) -> u64 {
    if locate(ai_dir).is_some() {
        return 0;
    }
    lf_ai::assets::ffmpeg().map_or(0, |a| a.size)
}

fn command(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    c.arg("-hide_banner").arg("-nostdin");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up.
        c.creation_flags(0x0800_0000);
    }
    c
}

/// Runs FFmpeg with `args`; its last lines of complaint when it fails.
fn run(ffmpeg: &Path, args: &[String]) -> Result<Vec<u8>, String> {
    log::info!("ffmpeg {}", args.join(" "));
    let out = command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{NO_FFMPEG} ({e})"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        log::warn!("ffmpeg failed: {err}");
        return Err(format!("{FFMPEG_FAILED} ({})", tail.join(" ").trim()));
    }
    Ok(out.stdout)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The sound of `video` as an AAC `.m4a` at `out` (for subtitles).
pub fn extract_audio(ffmpeg: &Path, video: &Path, out: &Path) -> Result<(), String> {
    run(
        ffmpeg,
        &[
            "-y".into(),
            "-i".into(),
            s(video),
            "-vn".into(),
            "-ac".into(),
            "1".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "96k".into(),
            s(out),
        ],
    )
    .map(|_| ())
}

/// `path`'s length in seconds, read from FFmpeg's description of it.
pub fn duration(ffmpeg: &Path, path: &Path) -> Result<f64, String> {
    let out = command(ffmpeg)
        .arg("-i")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{NO_FFMPEG} ({e})"))?;
    parse_duration(&String::from_utf8_lossy(&out.stderr))
        .ok_or_else(|| format!("{} has no length FFmpeg can read.", path.display()))
}

/// `Duration: 00:01:23.45` → 83.45.
pub fn parse_duration(text: &str) -> Option<f64> {
    let at = text.find("Duration: ")? + "Duration: ".len();
    let hms = text[at..].split(',').next()?.trim();
    let mut parts = hms.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// `path`'s sound as mono floats at `rate`.
pub fn decode_mono(ffmpeg: &Path, path: &Path, rate: u32) -> Result<Vec<f32>, String> {
    let raw = run(
        ffmpeg,
        &[
            "-i".into(),
            s(path),
            "-vn".into(),
            "-ac".into(),
            "1".into(),
            "-ar".into(),
            rate.to_string(),
            "-f".into(),
            "f32le".into(),
            "-".into(),
        ],
    )?;
    Ok(raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

/// The beats of `samples` (mono at `rate`), in seconds from the start: the tempo that best
/// fits the onsets (60–180 a minute) and the phase that lands most of them on beats.
pub fn beats(samples: &[f32], rate: u32) -> Vec<f64> {
    let frames = samples.len() / HOP;
    if frames < 8 {
        return Vec::new();
    }
    let energy: Vec<f32> = (0..frames)
        .map(|f| {
            samples[f * HOP..(f + 1) * HOP]
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
                .sqrt()
        })
        .collect();
    let mut flux = vec![0.0f32; frames];
    for i in 1..frames {
        flux[i] = (energy[i] - energy[i - 1]).max(0.0);
    }
    let fps = rate as f64 / HOP as f64;
    let lag_min = (fps * 60.0 / 180.0).floor().max(1.0) as usize;
    let lag_max = ((fps * 60.0 / 60.0).ceil() as usize).min(frames - 1);
    let mut best = (lag_min, f32::MIN);
    for lag in lag_min..=lag_max.max(lag_min) {
        let score: f32 =
            (lag..frames).map(|i| flux[i] * flux[i - lag]).sum::<f32>() / (frames - lag) as f32;
        // A slight lean to faster tempi: half the tempo always scores nearly as well.
        let score = score * (1.0 + 0.1 * (lag_max - lag) as f32 / lag_max.max(1) as f32);
        if score > best.1 {
            best = (lag, score);
        }
    }
    // The whole-frame spacing refined to a fraction of a frame (so the beats do not drift
    // over a long song), with the phase that lands most onsets on beats.
    let lag = best.0 as f64;
    let mut fit = (lag, 0usize, f32::MIN);
    let mut l = (lag - 1.0).max(1.0);
    while l <= lag + 1.0 {
        for offset in 0..(l.ceil() as usize) {
            let (mut sum, mut n) = (0.0f32, 0usize);
            let mut t = offset as f64;
            while (t.round() as usize) < frames {
                sum += flux[t.round() as usize];
                n += 1;
                t += l;
            }
            let score = sum / n.max(1) as f32;
            if score > fit.2 {
                fit = (l, offset, score);
            }
        }
        l += 0.05;
    }
    let (l, offset, _) = fit;
    (0..)
        .map(|k| offset as f64 + k as f64 * l)
        .take_while(|&f| f < frames as f64)
        .map(|f| f / fps)
        .collect()
}

/// How long each clip is shown: a whole number of beats each (at least one, never more than
/// the clip lasts), cut on `beats`; when the beats run out the last spacing goes on. Returns
/// each clip's length in seconds and where the music starts (the first beat).
pub fn cuts(beats: &[f64], clips: &[f64]) -> (Vec<f64>, f64) {
    if beats.len() < 2 {
        return (clips.to_vec(), 0.0);
    }
    let period = (beats[beats.len() - 1] - beats[0]) / (beats.len() - 1) as f64;
    let at = |k: usize| -> f64 {
        beats
            .get(k)
            .copied()
            .unwrap_or_else(|| beats[beats.len() - 1] + (k + 1 - beats.len()) as f64 * period)
    };
    let mut k = 0;
    let mut out = Vec::with_capacity(clips.len());
    for &len in clips {
        let most = ((len + 1e-6) / period).floor().max(1.0) as usize;
        let n = ((len / period).round() as usize).clamp(1, most);
        out.push(at(k + n) - at(k));
        k += n;
    }
    (out, beats[0])
}

/// The H.264 encoder this FFmpeg has (the LGPL build: OpenH264, or the system's own), else
/// MPEG-4 part 2.
pub fn encoder(ffmpeg: &Path) -> String {
    let list = command(ffmpeg)
        .arg("-encoders")
        .stdin(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    pick_encoder(&list).to_owned()
}

/// Whether this FFmpeg has the filter `name` (`subtitles` needs libass).
pub fn has_filter(ffmpeg: &Path, name: &str) -> bool {
    let list = command(ffmpeg)
        .arg("-filters")
        .stdin(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    lists(&list, name)
}

/// Whether `list` (`ffmpeg -encoders` or `-filters`: flags, then the name) names `name`.
fn lists(list: &str, name: &str) -> bool {
    list.lines()
        .any(|l| l.split_whitespace().nth(1) == Some(name))
}

/// The first of the encoders we like that `list` (`ffmpeg -encoders`) names.
pub fn pick_encoder(list: &str) -> &'static str {
    ["libopenh264", "h264_mf", "h264_videotoolbox", "libx264"]
        .into_iter()
        .find(|e| lists(list, e))
        .unwrap_or("mpeg4")
}

/// A path as FFmpeg's `subtitles` filter reads it (`\`, `:` and `'` escaped, twice: once for
/// the option, once for the filter graph).
pub fn filter_path(p: &Path) -> String {
    let raw = p.to_string_lossy().replace('\\', "/");
    let once = raw.replace(':', "\\:").replace('\'', "\\'");
    once.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace(',', "\\,")
        .replace(';', "\\;")
}

/// What a reel is made of.
#[derive(Debug, Clone, PartialEq)]
pub struct Reel {
    pub clips: Vec<PathBuf>,
    /// How long each clip shows (seconds, from [`cuts`]).
    pub lengths: Vec<f64>,
    pub music: PathBuf,
    /// Where the music starts (seconds).
    pub music_start: f64,
    pub subtitles: Option<PathBuf>,
    /// Whether the subtitles are burned into the picture (FFmpeg has libass) or added as a
    /// subtitle track ([`SOFT_SUBTITLES`]).
    pub burn_subtitles: bool,
    pub out: PathBuf,
    pub encoder: String,
}

/// FFmpeg's arguments for `reel`.
pub fn reel_args(reel: &Reel) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".into()];
    for c in &reel.clips {
        args.extend(["-i".into(), s(c)]);
    }
    args.extend([
        "-ss".into(),
        format!("{:.3}", reel.music_start),
        "-i".into(),
        s(&reel.music),
    ]);
    let n = reel.clips.len();
    // Without libass the subtitles are an input of their own, written as an MP4 text track.
    let track = reel.subtitles.as_ref().filter(|_| !reel.burn_subtitles);
    if let Some(srt) = track {
        args.extend(["-i".into(), s(srt)]);
    }
    let total: f64 = reel.lengths.iter().sum();
    let mut graph = String::new();
    for (i, len) in reel.lengths.iter().enumerate() {
        graph.push_str(&format!(
            "[{i}:v]trim=duration={len:.3},setpts=PTS-STARTPTS,\
             scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease,\
             pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={FPS},format=yuv420p[v{i}];"
        ));
    }
    for i in 0..n {
        graph.push_str(&format!("[v{i}]"));
    }
    graph.push_str(&format!("concat=n={n}:v=1:a=0[vc];"));
    match reel.subtitles.as_ref().filter(|_| reel.burn_subtitles) {
        Some(srt) => graph.push_str(&format!("[vc]subtitles=filename={}[v];", filter_path(srt))),
        None => graph.push_str("[vc]null[v];"),
    }
    let fade = (total - 2.0).max(0.0);
    graph.push_str(&format!(
        "[{n}:a]atrim=duration={total:.3},asetpts=PTS-STARTPTS,afade=t=out:st={fade:.3}:d=2[a]"
    ));
    args.extend([
        "-filter_complex".into(),
        graph,
        "-map".into(),
        "[v]".into(),
        "-map".into(),
        "[a]".into(),
    ]);
    if track.is_some() {
        args.extend([
            "-map".into(),
            format!("{}:s", n + 1),
            "-c:s".into(),
            "mov_text".into(),
        ]);
    }
    args.extend(["-c:v".into(), reel.encoder.clone()]);
    if reel.encoder != "libx264" {
        args.extend(["-b:v".into(), "10M".into()]);
    }
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "192k".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-t".into(),
        format!("{total:.3}"),
        s(&reel.out),
    ]);
    args
}

impl Reel {
    /// The reel's length in seconds.
    pub fn total(&self) -> f64 {
        self.lengths.iter().sum()
    }
}

/// Plans the reel: each clip's length read, the music's beats found and the clips cut on
/// them. Subtitles are added after, timed to [`Reel::music_start`].
pub fn plan(ffmpeg: &Path, clips: &[PathBuf], music: &Path, out: &Path) -> Result<Reel, String> {
    if clips.is_empty() {
        return Err("No clips were made, so there is no reel.".to_owned());
    }
    let mut lengths = Vec::with_capacity(clips.len());
    for c in clips {
        lengths.push(duration(ffmpeg, c)?);
    }
    let samples = decode_mono(ffmpeg, music, BEAT_RATE)?;
    let found = beats(&samples, BEAT_RATE);
    let (lengths, music_start) = cuts(&found, &lengths);
    Ok(Reel {
        clips: clips.to_vec(),
        lengths,
        music: music.to_path_buf(),
        music_start,
        subtitles: None,
        burn_subtitles: has_filter(ffmpeg, "subtitles"),
        out: out.to_path_buf(),
        encoder: encoder(ffmpeg),
    })
}

/// The part of `music` the reel plays (`start`, `len` seconds) as an `.m4a` at `out`: what
/// its subtitles are made from, so they are timed to the reel.
pub fn trim_audio(
    ffmpeg: &Path,
    music: &Path,
    start: f64,
    len: f64,
    out: &Path,
) -> Result<(), String> {
    run(
        ffmpeg,
        &[
            "-y".into(),
            "-ss".into(),
            format!("{start:.3}"),
            "-t".into(),
            format!("{len:.3}"),
            "-i".into(),
            s(music),
            "-vn".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "128k".into(),
            s(out),
        ],
    )
    .map(|_| ())
}

/// Writes `reel` to its `out` through a temporary name. Returns `out`.
pub fn render(ffmpeg: &Path, reel: &Reel) -> Result<PathBuf, String> {
    let tmp = reel.out.with_extension("lfreel.mp4");
    let mut through = reel.clone();
    through.out = tmp.clone();
    let result = run(ffmpeg, &reel_args(&through)).and_then(|_| {
        std::fs::rename(&tmp, &reel.out).map_err(|e| format!("The reel could not be saved ({e})."))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map(|()| reel.out.clone())
}

/// [`plan`] and [`render`] in one, with `subtitles` burned in if given.
pub fn make(
    ffmpeg: &Path,
    clips: &[PathBuf],
    music: &Path,
    subtitles: Option<&Path>,
    out: &Path,
) -> Result<PathBuf, String> {
    let mut reel = plan(ffmpeg, clips, music, out)?;
    reel.subtitles = subtitles.map(Path::to_path_buf);
    render(ffmpeg, &reel)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click on every beat at `bpm` for `secs`, with a little noise between.
    fn clicks(bpm: f64, secs: f64, offset: f64) -> Vec<f32> {
        let rate = BEAT_RATE as f64;
        let n = (secs * rate) as usize;
        let mut out: Vec<f32> = (0..n).map(|i| ((i * 7919) % 13) as f32 / 1300.0).collect();
        let period = 60.0 / bpm;
        let mut t = offset;
        while t < secs {
            let at = (t * rate) as usize;
            for k in 0..400.min(n.saturating_sub(at)) {
                out[at + k] += (1.0 - k as f32 / 400.0) * if k % 2 == 0 { 0.9 } else { -0.9 };
            }
            t += period;
        }
        out
    }

    #[test]
    fn the_beats_of_a_click_track_are_found() {
        let found = beats(&clicks(120.0, 20.0, 0.25), BEAT_RATE);
        assert!(found.len() > 30, "{}", found.len());
        let period = (found[found.len() - 1] - found[0]) / (found.len() - 1) as f64;
        assert!((period - 0.5).abs() < 0.03, "{period}");
        // On the clicks: the first beat near a quarter second (one frame is 46 ms).
        let first = found[0] % 0.5;
        assert!((first - 0.25).abs() < 0.06, "{first}");
    }

    #[test]
    fn clips_are_cut_on_whole_beats() {
        let beats: Vec<f64> = (0..40).map(|i| 0.2 + i as f64 * 0.5).collect();
        let (lens, start) = cuts(&beats, &[5.0, 4.2, 0.3, 10.0]);
        assert!((start - 0.2).abs() < 1e-9);
        // 10 beats, 8 (not more than 4.2 s), at least 1, 20.
        let want = [5.0, 4.0, 0.5, 10.0];
        for (a, b) in lens.iter().zip(want) {
            assert!((a - b).abs() < 1e-9, "{lens:?}");
        }
        // Past the last beat the spacing goes on.
        let (lens, _) = cuts(&beats[..3], &[5.0]);
        assert!((lens[0] - 5.0).abs() < 1e-9);
        // No beats: the clips' own lengths.
        assert_eq!(cuts(&[], &[3.0]), (vec![3.0], 0.0));
    }

    #[test]
    fn durations_and_encoders_are_read() {
        let text = "Input #0, mov,mp4\n  Duration: 00:01:23.45, start: 0.000000, bitrate: 1 kb/s";
        assert_eq!(parse_duration(text), Some(83.45));
        assert_eq!(parse_duration("nothing"), None);
        let list = " V....D libx264              H.264\n V....D libopenh264          OpenH264\n";
        assert_eq!(pick_encoder(list), "libopenh264");
        assert_eq!(pick_encoder(" V....D mpeg4   MPEG-4"), "mpeg4");
    }

    #[test]
    fn the_reel_command_joins_the_clips_on_the_music() {
        let reel = Reel {
            clips: vec!["a.mp4".into(), "b.mp4".into()],
            lengths: vec![2.0, 3.0],
            music: "song.mp3".into(),
            music_start: 0.25,
            subtitles: Some(PathBuf::from("C:\\shoot\\it's.srt")),
            burn_subtitles: true,
            out: "reel.mp4".into(),
            encoder: "libopenh264".into(),
        };
        let args = reel_args(&reel);
        let graph = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(graph.contains("[0:v]trim=duration=2.000"));
        assert!(graph.contains("[v0][v1]concat=n=2:v=1:a=0[vc]"));
        assert!(graph.contains("[2:a]atrim=duration=5.000"));
        assert!(
            graph.contains("subtitles=filename=C\\\\:/shoot/it\\\\\\'s.srt"),
            "{graph}"
        );
        assert!(args.windows(2).any(|w| w == ["-ss", "0.250"]));
        assert!(args.windows(2).any(|w| w == ["-c:v", "libopenh264"]));
        assert_eq!(args.last().unwrap(), "reel.mp4");
        assert!(!args.iter().any(|a| a == "mov_text"));

        // Without libass: the subtitles are the third input, mapped as a text track.
        let soft = Reel {
            burn_subtitles: false,
            ..reel
        };
        let args = reel_args(&soft);
        let graph = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(!graph.contains("subtitles="), "{graph}");
        assert!(graph.contains("[vc]null[v]"));
        assert!(args.windows(2).any(|w| w == ["-i", "C:\\shoot\\it's.srt"]));
        assert!(args.windows(2).any(|w| w == ["-map", "3:s"]));
        assert!(args.windows(2).any(|w| w == ["-c:s", "mov_text"]));
        assert_eq!(args.last().unwrap(), "reel.mp4");
    }

    #[test]
    fn ffmpeg_is_looked_for_beside_the_app_first() {
        let ai = Path::new("/nowhere/ai");
        let exe = Path::new("/opt/app/bin/lensflow-image-editor");
        let found = candidates(Some(exe), None, ai);
        assert_eq!(found[0], Path::new("/opt/app/bin").join(program_name()));
        if cfg!(target_os = "linux") {
            assert_eq!(
                found[1],
                Path::new("/opt/app/bin/../lib/lensflow-image-editor/ffmpeg")
            );
        }
        if cfg!(target_os = "macos") {
            assert!(found.contains(&PathBuf::from("/opt/homebrew/bin/ffmpeg")));
            assert!(found.contains(&PathBuf::from("/usr/local/bin/ffmpeg")));
        }
        // Nothing downloaded in an AI folder that does not exist.
        assert!(!found.iter().any(|p| p.starts_with(ai)));
        assert!(lists(" .. subtitles  V->V  Render", "subtitles"));
        assert!(!lists(" .. ass  V->V  Render", "subtitles"));
    }

    /// Inside a mounted AppImage the binary is `<mount>/usr/bin/lensflow-image-editor` and
    /// build-appimage.sh puts FFmpeg beside it; the mount's root (`$APPDIR`) is asked too, and
    /// gives the same places when the executable's path is unknown.
    #[test]
    fn ffmpeg_is_found_inside_an_appimage() {
        let ai = Path::new("/nowhere/ai");
        let mount = Path::new("/tmp/.mount_lensflAbC123");
        let exe = mount.join("usr/bin/lensflow-image-editor");
        let found = candidates(Some(&exe), Some(mount), ai);
        let beside = mount.join("usr/bin").join(program_name());
        assert_eq!(found[0], beside);
        if cfg!(target_os = "linux") {
            // Each place once: the root's usr/bin is the binary's own folder.
            assert_eq!(found.iter().filter(|p| **p == beside).count(), 1);
            assert!(found.contains(&mount.join("usr/lib/lensflow-image-editor/ffmpeg")));
            let rootless = candidates(None, Some(mount), ai);
            assert_eq!(
                rootless,
                vec![
                    mount.join("usr/bin/ffmpeg"),
                    mount.join("usr/lib/lensflow-image-editor/ffmpeg"),
                ]
            );
        } else {
            // Not an AppImage platform: $APPDIR is never asked.
            assert!(
                candidates(None, Some(mount), ai)
                    .iter()
                    .all(|p| !p.starts_with(mount))
            );
        }
    }

    /// With an FFmpeg on this computer, a real (tiny) reel is made end to end.
    #[test]
    fn a_reel_is_made_with_a_real_ffmpeg() {
        let Some(ffmpeg) = on_path() else {
            eprintln!("no ffmpeg on the PATH: skipped");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mk = |args: &[&str]| {
            let ok = command(&ffmpeg)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            assert!(ok, "{args:?}");
        };
        let a = dir.path().join("a.mp4");
        let b = dir.path().join("b.mp4");
        let music = dir.path().join("music.wav");
        for (clip, colour) in [(&a, "red"), (&b, "blue")] {
            mk(&[
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={colour}:s=160x90:d=2:r=30"),
                "-c:v",
                "mpeg4",
                clip.to_str().unwrap(),
            ]);
        }
        mk(&[
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=8",
            music.to_str().unwrap(),
        ]);
        let extracted = dir.path().join("sound.m4a");
        extract_audio(&ffmpeg, &music, &extracted).unwrap();
        assert!((duration(&ffmpeg, &extracted).unwrap() - 8.0).abs() < 0.2);
        let out = dir.path().join("reel.mp4");
        let made = make(&ffmpeg, &[a, b], &music, None, &out).unwrap();
        assert_eq!(made, out);
        let len = duration(&ffmpeg, &out).unwrap();
        assert!(len > 1.0 && len < 4.5, "{len}");

        // Subtitles as a track (an FFmpeg without libass), and burned in when it has it.
        let srt = dir.path().join("words.srt");
        std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,500\nHello\n").unwrap();
        let mut reel = plan(&ffmpeg, &[dir.path().join("a.mp4")], &music, &out).unwrap();
        reel.subtitles = Some(srt);
        let burn = reel.burn_subtitles;
        for burned in [false, true].into_iter().filter(|b| !b || burn) {
            reel.burn_subtitles = burned;
            render(&ffmpeg, &reel).unwrap();
            let probe = command(&ffmpeg)
                .arg("-i")
                .arg(&out)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&probe.stderr);
            assert_eq!(text.contains("Subtitle: mov_text"), !burned, "{text}");
        }
    }
}
