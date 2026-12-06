//! The files the AI tools need, fetched the first time a tool is used: ONNX Runtime itself
//! (Microsoft's official build, from its GitHub release) and each model. Nothing is bundled
//! with the app. Every file is pinned by size and SHA-256 and checked before it is used; a
//! file that does not match is deleted, never run. Downloads go through a temporary name, so
//! a stopped or failed download leaves nothing half-written.
//!
//! The licences: ONNX Runtime MIT; IS-Net (subject) Apache-2.0; SkySeg MIT; SCUNet
//! Apache-2.0; Real-ESRGAN BSD-3-Clause; LaMa Apache-2.0; YuNet MIT;
//! open-closed-eye-0001 Apache-2.0; MediaPipe selfie multiclass Apache-2.0; SFace Apache-2.0;
//! CLIP ViT-B/32 MIT; MobileSAM Apache-2.0; MediaPipe Face Mesh V2 Apache-2.0; Depth
//! Anything V2 Small Apache-2.0; FFmpeg (the LGPL build, run as a separate program for the
//! highlight reels, never linked) LGPL-2.1-or-later.
//! See `NOTICE`.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::AiError;

/// How a download becomes the file the app uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unpack {
    /// The download is the file.
    File,
    /// A zip archive: keep the member with this file name.
    Zip(&'static str),
    /// A gzipped tar archive: keep the regular file whose name starts with this.
    Tgz(&'static str),
    /// A gzipped tar archive: keep every regular file whose path contains this, flat, in a
    /// folder named as the asset.
    TgzFolder(&'static str),
    /// An xz-compressed tar archive: keep the regular file with this file name (made
    /// executable: a program).
    TarXz(&'static str),
}

/// One file to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    /// What the app calls it (and its file name in the AI folder).
    pub file: &'static str,
    pub url: &'static str,
    /// The same file on LensFlow's own mirror, tried first when there is one: an upstream that
    /// prunes old builds (BtbN's FFmpeg autobuilds) must not break a pinned download. Both
    /// are checked against the same size and SHA-256.
    pub mirror: Option<&'static str>,
    /// The download's size and SHA-256 (of the archive, for an archive).
    pub size: u64,
    pub sha256: &'static str,
    pub unpack: Unpack,
}

/// The ONNX Runtime version the app loads.
pub const RUNTIME_VERSION: &str = "1.31.1";

/// ONNX Runtime for this computer, if there is an official build for it.
pub fn runtime() -> Option<Asset> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some(Asset {
        file: "onnxruntime-1.31.1.dll",
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip",
        size: 82_929_944,
        sha256: "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c",
        mirror: None,
        unpack: Unpack::Zip("onnxruntime.dll"),
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(Asset {
        file: "libonnxruntime-1.31.1.so",
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-linux-x64-1.31.1.tgz",
        size: 11_413_655,
        sha256: "c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9",
        mirror: None,
        unpack: Unpack::Tgz("libonnxruntime.so.1"),
    });
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Some(Asset {
        file: "libonnxruntime-1.31.1.so",
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-linux-aarch64-1.31.1.tgz",
        size: 10_332_381,
        sha256: "5317505e2da99be65f8e2775ba3c2afd6d2961fd78aba1bd8f56159f48820c78",
        mirror: None,
        unpack: Unpack::Tgz("libonnxruntime.so.1"),
    });
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some(Asset {
        file: "libonnxruntime-1.31.1.dylib",
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-osx-arm64-1.31.1.tgz",
        size: 36_936_435,
        sha256: "2e1344a1926ee50eb25b38153cb6992c3567515aef0e677a1a520a1798896d6f",
        mirror: None,
        unpack: Unpack::Tgz("libonnxruntime.1"),
    });
    #[allow(unreachable_code)]
    None
}

/// IS-Net (general use): the main subject, 1024 × 1024.
pub const SUBJECT: Asset = Asset {
    file: "isnet-general-use.onnx",
    url: "https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx",
    size: 178_648_008,
    sha256: "60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a",
    mirror: None,
    unpack: Unpack::File,
};

/// SkySeg: the sky, 320 × 320.
pub const SKY: Asset = Asset {
    file: "skyseg.onnx",
    url: "https://huggingface.co/bukuroo/SkySeg-ONNX/resolve/main/skyseg.onnx",
    size: 175_997_079,
    sha256: "ab9c34c64c3d821220a2886a4a06da4642ffa14d5b30e8d5339056a089aa1d39",
    mirror: None,
    unpack: Unpack::File,
};

/// SCUNet (real-world, PSNR): blind denoising; the graph and its weights.
pub const DENOISE: Asset = Asset {
    file: "scunet_color_real_psnr.onnx",
    url: "https://huggingface.co/Heliosoph/scunet-onnx/resolve/main/scunet_color_real_psnr.onnx",
    size: 3_798_678,
    sha256: "231be201ab413dbc999d7951caa9844846b93a12a40a41e037d6b5888ed4e88c",
    mirror: None,
    unpack: Unpack::File,
};
pub const DENOISE_DATA: Asset = Asset {
    file: "scunet_color_real_psnr.onnx.data",
    url: "https://huggingface.co/Heliosoph/scunet-onnx/resolve/main/scunet_color_real_psnr.onnx.data",
    size: 73_138_176,
    sha256: "98825ea1210b641c71e5f052f582c70c49fd44b35387ebe2c034268c17df3feb",
    mirror: None,
    unpack: Unpack::File,
};

/// Real-ESRGAN general x4v3: 4× super-resolution.
pub const UPSCALE: Asset = Asset {
    file: "realesr-general-x4v3.onnx",
    url: "https://huggingface.co/Heliosoph/realesrgan-onnx/resolve/main/realesr-general-x4v3.onnx",
    size: 4_871_181,
    sha256: "09b757accd747d7e423c1d352b3e8f23e77cc5742d04bae958d4eb8082b76fa4",
    mirror: None,
    unpack: Unpack::File,
};

/// LaMa (big-lama, fp32): inpainting at 512 × 512.
pub const INPAINT: Asset = Asset {
    file: "lama_fp32.onnx",
    url: "https://huggingface.co/Carve/LaMa-ONNX/resolve/main/lama_fp32.onnx",
    size: 208_044_816,
    sha256: "1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6",
    mirror: None,
    unpack: Unpack::File,
};

/// YuNet (2023mar): faces, 640 × 640.
pub const FACES: Asset = Asset {
    file: "face_detection_yunet_2023mar.onnx",
    url: "https://huggingface.co/opencv/face_detection_yunet/resolve/main/face_detection_yunet_2023mar.onnx",
    size: 232_589,
    sha256: "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
    mirror: None,
    unpack: Unpack::File,
};

/// SFace (OpenCV zoo, 2021dec, Apache-2.0): a 128-number description of a face aligned to
/// 112 × 112, for telling people apart. Its input normalisation is part of the graph.
pub const IDENTITY: Asset = Asset {
    file: "face_recognition_sface_2021dec.onnx",
    url: "https://huggingface.co/opencv/face_recognition_sface/resolve/3d7082438a6e4551e840c9b2bb60b71e8da4b524/face_recognition_sface_2021dec.onnx",
    size: 38_696_353,
    sha256: "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
    mirror: None,
    unpack: Unpack::File,
};

/// CLIP ViT-B/32's image model (OpenAI, MIT; int8-quantised ONNX by Xenova): a photo as 512
/// numbers in the space the keyword list's text descriptions share, at 224 × 224.
pub const CLIP_VISION: Asset = Asset {
    file: "clip-vit-base-patch32-vision-int8.onnx",
    url: "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/onnx/vision_model_quantized.onnx",
    size: 89_117_001,
    sha256: "583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299",
    mirror: None,
    unpack: Unpack::File,
};

/// MobileSAM's image encoder (Apache-2.0, ONNX by Acly): a photo scaled to 1024 on its
/// longest side as 64 × 64 × 256 numbers, normalised and padded inside the graph.
pub const SAM_ENCODER: Asset = Asset {
    file: "mobile_sam_image_encoder.onnx",
    url: "https://huggingface.co/Acly/MobileSAM/resolve/0d3b403339b4674a82493d5e97964dd78089ddc8/mobile_sam_image_encoder.onnx",
    size: 28_157_093,
    sha256: "580f5fb648ea1062c0aabc26217aed56921985f03f0cbbd852bba81d760cc749",
    mirror: None,
    unpack: Unpack::File,
};

/// Segment Anything's prompt decoder (Apache-2.0), answering several masks per click.
pub const SAM_DECODER: Asset = Asset {
    file: "sam_mask_decoder_multi.onnx",
    url: "https://huggingface.co/Acly/MobileSAM/resolve/0d3b403339b4674a82493d5e97964dd78089ddc8/sam_mask_decoder_multi.onnx",
    size: 16_496_559,
    sha256: "8976b90a87ba50a6a72217a5ff994f7d25ce16f2229fcc1ed259e1294c622ffe",
    mirror: None,
    unpack: Unpack::File,
};

/// MediaPipe's face landmarker (Face Mesh V2, Google, Apache-2.0): 478 points on a face cut
/// out at 256 × 256. Google's float16 model converted to ONNX with its weights unchanged.
pub const FACE_MESH: Asset = Asset {
    file: "face_landmarks.onnx",
    url: "https://huggingface.co/naklitechie/face-landmarks-onnx/resolve/575c33816c840c5b156398adb485e4f8d138adc2/face_landmarks.onnx",
    size: 4_920_995,
    sha256: "f38c3321ceffbc9e95103480ad38cc3f52e7e1bde2bcee7cd9355d0b9138ac0c",
    mirror: None,
    unpack: Unpack::File,
};

/// Depth Anything V2 Small (Apache-2.0; ONNX by onnx-community): relative inverse depth for
/// Lens blur. Only the Small model is Apache-2.0 (the larger ones are non-commercial).
pub const DEPTH: Asset = Asset {
    file: "depth-anything-v2-small.onnx",
    url: "https://huggingface.co/onnx-community/depth-anything-v2-small/resolve/4472b7362082ad9968fee890ca0f1e5aca36b93d/onnx/model.onnx",
    size: 99_060_839,
    sha256: "afb6a5c28f3b6bf1618c6e43f02073ef9dfdc70e937502d51603e57b0a1df10c",
    mirror: None,
    unpack: Unpack::File,
};

/// MediaPipe's selfie multiclass segmenter (Google, Apache-2.0), 256 × 256: background,
/// hair, body skin, face skin, clothes, accessories. The TFLite model converted to ONNX
/// with its weights unchanged (the conversion's card pins the source TFLite's SHA-256).
pub const PEOPLE: Asset = Asset {
    file: "selfie_multiclass_256x256.onnx",
    url: "https://huggingface.co/senty-au/selfie_multiclass_256x256-ONNX/resolve/6db8421a7150ac20558f2c24675078eb3a1a04d0/onnx/model.onnx",
    size: 16_454_560,
    sha256: "35ec1ecd9ee7f85073c99c00020b7f6751b69506eeacf683bc8665f6117f85b0",
    mirror: None,
    unpack: Unpack::File,
};

/// Intel's open-closed-eye-0001 (Open Model Zoo, Apache-2.0): whether an eye is closed,
/// 32 × 32.
pub const EYES: Asset = Asset {
    file: "open_closed_eye.onnx",
    url: "https://storage.openvinotoolkit.org/repositories/open_model_zoo/public/2022.1/open-closed-eye-0001/open_closed_eye.onnx",
    size: 46_164,
    sha256: "4daa100034482525a26c9afb9297c16580a531189e66e3d2b2ac7d32becfd593",
    mirror: None,
    unpack: Unpack::File,
};

/// The lensfun lens database (CC-BY-SA 3.0): its `data/db` XML files from a pinned
/// snapshot, for automatic lens profiles (not AI, but fetched and checked the same way).
pub const LENSFUN: Asset = Asset {
    file: "lensfun-db",
    url: "https://codeload.github.com/lensfun/lensfun/tar.gz/bc5615d6278cb5fb75dd53e74015367453d5591d",
    size: 2_938_798,
    sha256: "b56bff238bd9b8f6e517785de9361a11608f0d2afbfa9e21ce4a33d69d5c2046",
    mirror: None,
    unpack: Unpack::TgzFolder("/data/db/"),
};

/// The FFmpeg version the highlight reels run.
pub const FFMPEG_VERSION: &str = "8.1.4";

/// LensFlow's mirror of the pinned FFmpeg files: release assets of this repository under the
/// tag `ffmpeg-<version>`, uploaded by `scripts/release/mirror-ffmpeg.sh` (or the
/// `.github/workflows/ffmpeg.yml` run with "mirror" ticked) after checking each against the
/// pins below. The release also holds FFmpeg's source for the same version (the LGPL offer).
macro_rules! ffmpeg_mirror {
    () => {
        "https://github.com/sandeepnarware/lensflow-image-editor/releases/download/ffmpeg-8.1.4/"
    };
}

/// The mirror's address (see [`ffmpeg`]); the release scripts upload to the same tag.
pub const FFMPEG_MIRROR: &str = ffmpeg_mirror!();

/// FFmpeg for this computer: the LGPL build (no GPL parts) from BtbN's FFmpeg-Builds, pinned
/// to one dated release, fetched from LensFlow's mirror first and BtbN's release second (BtbN
/// prunes old autobuilds). It is a separate program the app runs (never linked); only the
/// `ffmpeg` executable is kept. `None` where there is no pinned build. macOS has none yet:
/// `.github/workflows/ffmpeg.yml` builds an LGPL FFmpeg there (VideoToolbox, no libass) and
/// prints its size and SHA-256 to paste here, served only from the mirror; until then the app
/// uses a Homebrew or PATH `ffmpeg` (`lf-app`'s `reel::locate`).
/// `scripts/release/fetch-ffmpeg.sh` fetches the same files for the installers, with the same
/// pins.
pub fn ffmpeg() -> Option<Asset> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some(Asset {
        file: "ffmpeg-8.1.4.exe",
        url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48/ffmpeg-n8.1.4-win64-lgpl-8.1.zip",
        size: 171_084_773,
        sha256: "d81f1df9a5a09e246d64e8b92e9f674bb05bde97765f7a2e4c138c0c1f6d003b",
        mirror: Some(concat!(
            ffmpeg_mirror!(),
            "ffmpeg-n8.1.4-win64-lgpl-8.1.zip"
        )),
        unpack: Unpack::Zip("ffmpeg.exe"),
    });
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    return Some(Asset {
        file: "ffmpeg-8.1.4.exe",
        url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48/ffmpeg-n8.1.4-winarm64-lgpl-8.1.zip",
        size: 118_847_929,
        sha256: "4c94afe81f0cd901b541b3506ebcbd87740bed4622b7fa1837e3e317d1fa80d8",
        mirror: Some(concat!(
            ffmpeg_mirror!(),
            "ffmpeg-n8.1.4-winarm64-lgpl-8.1.zip"
        )),
        unpack: Unpack::Zip("ffmpeg.exe"),
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(Asset {
        file: "ffmpeg-8.1.4",
        url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48/ffmpeg-n8.1.4-linux64-lgpl-8.1.tar.xz",
        size: 56_624_184,
        sha256: "2dbce42648845a3c2f6907208a95b85e2e53eb1665ecd3fce2af1bcf8f7ca19f",
        mirror: Some(concat!(
            ffmpeg_mirror!(),
            "ffmpeg-n8.1.4-linux64-lgpl-8.1.tar.xz"
        )),
        unpack: Unpack::TarXz("ffmpeg"),
    });
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Some(Asset {
        file: "ffmpeg-8.1.4",
        url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-12-03-12-48/ffmpeg-n8.1.4-linuxarm64-lgpl-8.1.tar.xz",
        size: 48_501_036,
        sha256: "bc5fb8d961125fa7644125619a868c4c4462655c62b1f4387003c614692b69aa",
        mirror: Some(concat!(
            ffmpeg_mirror!(),
            "ffmpeg-n8.1.4-linuxarm64-lgpl-8.1.tar.xz"
        )),
        unpack: Unpack::TarXz("ffmpeg"),
    });
    #[allow(unreachable_code)]
    None
}

/// Where `asset` lives in `dir` once fetched.
pub fn path(dir: &Path, asset: &Asset) -> PathBuf {
    dir.join(asset.file)
}

/// Whether `asset` is already in `dir` (by name and, for a plain file, size).
pub fn present(dir: &Path, asset: &Asset) -> bool {
    match fs::metadata(path(dir, asset)) {
        Ok(m) if asset.unpack == Unpack::File => m.len() == asset.size,
        Ok(m) if matches!(asset.unpack, Unpack::TgzFolder(_)) => m.is_dir(),
        Ok(m) => m.len() > 0,
        Err(_) => false,
    }
}

/// How much `assets` still need to download, in bytes.
pub fn missing_bytes(dir: &Path, assets: &[Asset]) -> u64 {
    assets
        .iter()
        .filter(|a| !present(dir, a))
        .map(|a| a.size)
        .sum()
}

/// Makes sure `asset` is in `dir`, downloading and checking it if not. `progress(done,
/// total)` in bytes as it downloads; `stop` ends it (nothing is kept).
pub fn ensure(
    dir: &Path,
    asset: &Asset,
    progress: &mut dyn FnMut(u64, u64),
    stop: &AtomicBool,
) -> Result<PathBuf, AiError> {
    let out = path(dir, asset);
    if present(dir, asset) {
        return Ok(out);
    }
    fs::create_dir_all(dir).map_err(|e| AiError::Io(format!("the AI folder ({e})")))?;
    let part = dir.join(format!("{}.part", asset.file));
    let result = download(asset, &part, progress, stop).and_then(|()| unpack(asset, &part, &out));
    let _ = fs::remove_file(&part);
    result.map(|()| out)
}

/// The addresses `asset` is fetched from, in order: its mirror, then its own.
pub fn sources(asset: &Asset) -> Vec<&'static str> {
    asset.mirror.into_iter().chain([asset.url]).collect()
}

/// Downloads `asset` to `to` from the first of its [`sources`] that answers with the pinned
/// file. A source that fails or serves something else is passed over (and logged); the last
/// one's error is returned. A stop ends it at once.
fn download(
    asset: &Asset,
    to: &Path,
    progress: &mut dyn FnMut(u64, u64),
    stop: &AtomicBool,
) -> Result<(), AiError> {
    let mut last = AiError::Download(format!("{}: no address", asset.file));
    for url in sources(asset) {
        match download_from(url, asset, to, progress, stop) {
            Ok(()) => return Ok(()),
            Err(AiError::Stopped) => return Err(AiError::Stopped),
            Err(e) => {
                log::warn!("{} from {url}: {e}", asset.file);
                last = e;
            }
        }
    }
    Err(last)
}

fn download_from(
    url: &str,
    asset: &Asset,
    to: &Path,
    progress: &mut dyn FnMut(u64, u64),
    stop: &AtomicBool,
) -> Result<(), AiError> {
    log::info!("downloading {} from {url}", asset.file);
    let client = reqwest::blocking::Client::builder()
        .timeout(None)
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| AiError::Download(e.to_string()))?;
    let mut response = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|e| AiError::Download(e.to_string()))?;
    let mut file =
        fs::File::create(to).map_err(|e| AiError::Io(format!("{} ({e})", to.display())))?;
    let mut hash = Sha256::new();
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 16];
    progress(0, asset.size);
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(AiError::Stopped);
        }
        let n = response
            .read(&mut buf)
            .map_err(|e| AiError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > asset.size {
            return Err(AiError::Mismatch(asset.file));
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| AiError::Io(format!("{} ({e})", to.display())))?;
        progress(done, asset.size);
    }
    file.sync_all()
        .map_err(|e| AiError::Io(format!("{} ({e})", to.display())))?;
    if done != asset.size || hex::encode(hash.finalize()) != asset.sha256 {
        return Err(AiError::Mismatch(asset.file));
    }
    Ok(())
}

/// The checked download at `part` becomes `out` (renamed, or its member taken out).
fn unpack(asset: &Asset, part: &Path, out: &Path) -> Result<(), AiError> {
    let tmp = out.with_extension("unpacking");
    let io = |e: std::io::Error| AiError::Io(format!("{} ({e})", out.display()));
    match asset.unpack {
        Unpack::File => {
            fs::rename(part, out).map_err(io)?;
            return Ok(());
        }
        Unpack::Zip(name) => {
            let file = fs::File::open(part).map_err(io)?;
            let mut zip =
                zip::ZipArchive::new(file).map_err(|e| AiError::Download(e.to_string()))?;
            let index = (0..zip.len())
                .find(|&i| {
                    zip.by_index(i).is_ok_and(|f| {
                        f.is_file() && f.name().is_ok_and(|n| n.rsplit('/').next() == Some(name))
                    })
                })
                .ok_or(AiError::Mismatch(asset.file))?;
            let mut member = zip
                .by_index(index)
                .map_err(|e| AiError::Download(e.to_string()))?;
            let mut dest = fs::File::create(&tmp).map_err(io)?;
            std::io::copy(&mut member, &mut dest).map_err(io)?;
        }
        Unpack::Tgz(prefix) => {
            let file = fs::File::open(part).map_err(io)?;
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            let mut found = false;
            for entry in tar.entries().map_err(io)? {
                let mut entry = entry.map_err(io)?;
                let regular = entry.header().entry_type().is_file();
                let name = entry
                    .path()
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
                if regular && name.is_some_and(|n| n.starts_with(prefix)) {
                    let mut dest = fs::File::create(&tmp).map_err(io)?;
                    std::io::copy(&mut entry, &mut dest).map_err(io)?;
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(AiError::Mismatch(asset.file));
            }
        }
        Unpack::TarXz(name) => {
            let tar_path = tmp.with_extension("tar");
            {
                let mut input = std::io::BufReader::new(fs::File::open(part).map_err(io)?);
                let mut output = fs::File::create(&tar_path).map_err(io)?;
                if let Err(e) = lzma_rs::xz_decompress(&mut input, &mut output) {
                    let _ = fs::remove_file(&tar_path);
                    return Err(AiError::Download(format!("{} ({e:?})", asset.file)));
                }
            }
            let taken = take_tar_member(&tar_path, name, &tmp);
            let _ = fs::remove_file(&tar_path);
            if !taken.map_err(io)? {
                return Err(AiError::Mismatch(asset.file));
            }
            executable(&tmp).map_err(io)?;
        }
        Unpack::TgzFolder(within) => {
            let file = fs::File::open(part).map_err(io)?;
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            let _ = fs::remove_dir_all(&tmp);
            fs::create_dir_all(&tmp).map_err(io)?;
            let mut found = 0;
            for entry in tar.entries().map_err(io)? {
                let mut entry = entry.map_err(io)?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let path = entry
                    .path()
                    .map_err(io)?
                    .to_string_lossy()
                    .replace('\\', "/");
                // Flat, by file name only: nothing in the archive can write outside the folder.
                let name = path.rsplit('/').next().unwrap_or_default().to_owned();
                if path.contains(within) && !name.is_empty() && !name.starts_with('.') {
                    let mut dest = fs::File::create(tmp.join(&name)).map_err(io)?;
                    std::io::copy(&mut entry, &mut dest).map_err(io)?;
                    found += 1;
                }
            }
            if found == 0 {
                let _ = fs::remove_dir_all(&tmp);
                return Err(AiError::Mismatch(asset.file));
            }
            let _ = fs::remove_dir_all(out);
        }
    }
    fs::rename(&tmp, out).map_err(io)
}

/// Copies the regular file named `name` (by file name) out of the tar at `tar` to `to`;
/// false when there is none.
fn take_tar_member(tar: &Path, name: &str, to: &Path) -> std::io::Result<bool> {
    let mut archive = tar::Archive::new(fs::File::open(tar)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let regular = entry.header().entry_type().is_file();
        let file = entry
            .path()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        if regular && file.as_deref() == Some(name) {
            let mut dest = fs::File::create(to)?;
            std::io::copy(&mut entry, &mut dest)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Makes `path` runnable (a program unpacked from an archive).
fn executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_asset_is_pinned() {
        let all = [
            SUBJECT,
            SKY,
            DENOISE,
            DENOISE_DATA,
            UPSCALE,
            INPAINT,
            FACES,
            EYES,
            PEOPLE,
            LENSFUN,
        ]
        .into_iter()
        .chain(runtime())
        .chain(ffmpeg());
        for a in all {
            assert_eq!(a.sha256.len(), 64, "{}", a.file);
            assert!(a.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(a.url.starts_with("https://"), "{}", a.file);
            assert!(a.size > 0);
        }
    }

    #[test]
    fn a_present_file_is_not_fetched_again_and_sizes_add_up() {
        let dir = tempfile::tempdir().unwrap();
        let small = Asset {
            file: "x.onnx",
            url: "https://example.invalid/x.onnx",
            size: 3,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            mirror: None,
            unpack: Unpack::File,
        };
        assert_eq!(missing_bytes(dir.path(), &[small]), 3);
        fs::write(dir.path().join("x.onnx"), b"abc").unwrap();
        assert!(present(dir.path(), &small));
        let got = ensure(dir.path(), &small, &mut |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(got, dir.path().join("x.onnx"));
        assert_eq!(missing_bytes(dir.path(), &[small]), 0);
        // A file of the wrong size is not taken as present.
        fs::write(dir.path().join("x.onnx"), b"abcd").unwrap();
        assert!(!present(dir.path(), &small));
    }

    /// A leaked copy, for an [`Asset`]'s `&'static str` fields in a test.
    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    #[test]
    fn the_mirror_is_tried_first_and_upstream_second_with_the_same_pin() {
        use httpmock::prelude::*;
        let server = MockServer::start();
        let body = b"pinned bytes";
        let sha = hex::encode(Sha256::digest(body));
        let gone = server.mock(|when, then| {
            when.method(GET).path("/mirror/f.bin");
            then.status(404);
        });
        let wrong = server.mock(|when, then| {
            when.method(GET).path("/mirror/wrong.bin");
            then.status(200).body(b"other bytes!");
        });
        let upstream = server.mock(|when, then| {
            when.method(GET).path("/up/f.bin");
            then.status(200).body(body);
        });
        let mirrored = server.mock(|when, then| {
            when.method(GET).path("/mirror/good.bin");
            then.status(200).body(body);
        });
        let asset = |mirror: &str| Asset {
            file: "f.bin",
            url: leak(server.url("/up/f.bin")),
            mirror: Some(leak(server.url(mirror))),
            size: body.len() as u64,
            sha256: leak(sha.clone()),
            unpack: Unpack::File,
        };
        let stop = AtomicBool::new(false);
        // The mirror has lost the file: upstream serves it.
        let dir = tempfile::tempdir().unwrap();
        let got = ensure(dir.path(), &asset("/mirror/f.bin"), &mut |_, _| {}, &stop).unwrap();
        assert_eq!(fs::read(got).unwrap(), body);
        gone.assert_calls(1);
        upstream.assert_calls(1);
        // The mirror serves something that is not the pinned file: it is not kept.
        let dir = tempfile::tempdir().unwrap();
        let got = ensure(
            dir.path(),
            &asset("/mirror/wrong.bin"),
            &mut |_, _| {},
            &stop,
        )
        .unwrap();
        assert_eq!(fs::read(got).unwrap(), body);
        wrong.assert_calls(1);
        upstream.assert_calls(2);
        // The mirror has it: upstream is not asked.
        let dir = tempfile::tempdir().unwrap();
        let got = ensure(
            dir.path(),
            &asset("/mirror/good.bin"),
            &mut |_, _| {},
            &stop,
        )
        .unwrap();
        assert_eq!(fs::read(got).unwrap(), body);
        mirrored.assert_calls(1);
        upstream.assert_calls(2);
    }

    #[test]
    fn every_pinned_ffmpeg_has_a_mirror_on_the_ffmpeg_tag() {
        assert!(FFMPEG_MIRROR.ends_with(&format!("/ffmpeg-{FFMPEG_VERSION}/")));
        if let Some(a) = ffmpeg() {
            let mirror = a.mirror.unwrap_or(a.url);
            assert!(mirror.starts_with(FFMPEG_MIRROR), "{mirror}");
            assert_eq!(sources(&a).first(), Some(&mirror));
            // The mirror keeps the upstream file's name, so one pin covers both.
            assert_eq!(mirror.rsplit('/').next(), a.url.rsplit('/').next());
        }
    }

    #[test]
    fn a_zip_member_is_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("rt.zip.part");
        {
            let mut zip = zip::ZipWriter::new(fs::File::create(&part).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("pkg/lib/other.dll", opts).unwrap();
            zip.write_all(b"no").unwrap();
            zip.start_file("pkg/lib/onnxruntime.dll", opts).unwrap();
            zip.write_all(b"runtime").unwrap();
            zip.finish().unwrap();
        }
        let asset = Asset {
            file: "rt.dll",
            url: "https://example.invalid",
            size: 1,
            sha256: "",
            mirror: None,
            unpack: Unpack::Zip("onnxruntime.dll"),
        };
        let out = dir.path().join("rt.dll");
        unpack(&asset, &part, &out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"runtime");
    }

    #[test]
    fn a_program_is_taken_out_of_a_tar_xz_and_made_runnable() {
        let dir = tempfile::tempdir().unwrap();
        let mut tar_bytes = Vec::new();
        {
            let mut b = tar::Builder::new(&mut tar_bytes);
            for (name, body) in [
                ("ffmpeg-n8/bin/ffprobe", &b"probe"[..]),
                ("ffmpeg-n8/bin/ffmpeg", &b"the program"[..]),
            ] {
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                b.append_data(&mut h, name, body).unwrap();
            }
            b.finish().unwrap();
        }
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(&tar_bytes), &mut xz).unwrap();
        let part = dir.path().join("ff.part");
        fs::write(&part, &xz).unwrap();
        let asset = Asset {
            file: "ffmpeg-test",
            url: "https://example.invalid",
            size: 1,
            sha256: "",
            mirror: None,
            unpack: Unpack::TarXz("ffmpeg"),
        };
        let out = dir.path().join("ffmpeg-test");
        unpack(&asset, &part, &out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"the program");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&out).unwrap().permissions().mode() & 0o111,
                0o111
            );
        }
    }

    #[test]
    fn the_release_script_pins_the_same_ffmpeg() {
        let script = include_str!("../../../scripts/release/fetch-ffmpeg.sh");
        for (url, sha) in [
            (
                "ffmpeg-n8.1.4-win64-lgpl-8.1.zip",
                "d81f1df9a5a09e246d64e8b92e9f674bb05bde97765f7a2e4c138c0c1f6d003b",
            ),
            (
                "ffmpeg-n8.1.4-linux64-lgpl-8.1.tar.xz",
                "2dbce42648845a3c2f6907208a95b85e2e53eb1665ecd3fce2af1bcf8f7ca19f",
            ),
        ] {
            assert!(script.contains(url) && script.contains(sha), "{url}");
        }
        // The same mirror (the script's address has no trailing slash).
        assert!(script.contains(FFMPEG_MIRROR.trim_end_matches('/')));
        let mirror = include_str!("../../../scripts/release/mirror-ffmpeg.sh");
        assert!(mirror.contains(&format!("tag=\"ffmpeg-{FFMPEG_VERSION}\"")));
        if let Some(a) = ffmpeg() {
            assert!(script.contains(a.sha256), "{}", a.url);
            assert!(script.contains(&a.size.to_string()), "{}", a.url);
        }
    }
}
