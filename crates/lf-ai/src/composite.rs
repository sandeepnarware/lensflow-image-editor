//! Putting a cloud result back into the full-resolution photo.
//!
//! Cloud AI works on part of a photo: the box around what the mask covers, with a margin
//! ([`crop_box`]), sent at most [`SEND_EDGE`] pixels on its long side ([`send_size`]). What
//! comes back is scaled to the box and blended into the full-resolution render through the
//! mask, feathered inwards ([`feathered`]): every pixel the mask does not cover keeps the
//! render's value exactly (bit for bit), so the rest of the photo keeps its RAW quality.
//!
//! Large upscales go in tiles ([`upscale_in_tiles`]); the tiles overlap and are blended where
//! they meet ([`crate::tiles`]), so no seam shows.

use crate::tiles::{self, Tiling};
use crate::{AiError, Gray, Rgb};
use std::sync::atomic::AtomicBool;

/// The margin around the mask's box, as a share of the box's own size, each side.
pub const MARGIN: f64 = 0.15;
/// The longest side sent to the cloud.
pub const SEND_EDGE: usize = 2048;
/// A mask value at or below this is "not covered".
const OFF: f32 = 0.0;

/// A box in a picture's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn full(w: usize, h: usize) -> Rect {
        Rect { x: 0, y: 0, w, h }
    }
}

/// The box (in the mask's own pixels) around every pixel the mask covers, or `None` when it
/// covers nothing.
pub fn mask_bounds(mask: &Gray) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..mask.h {
        for x in 0..mask.w {
            if mask.data[y * mask.w + x] > OFF {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    (x0 != usize::MAX).then(|| Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// The box to send from a `w × h` photo for `mask` (the photo's shape at any size): the
/// mask's box in the photo's pixels, grown by `margin` of its size each side and kept inside
/// the photo. `None` when the mask covers nothing.
pub fn crop_box(mask: &Gray, w: usize, h: usize, margin: f64) -> Option<Rect> {
    let b = mask_bounds(mask)?;
    let (kx, ky) = (w as f64 / mask.w as f64, h as f64 / mask.h as f64);
    // One mask pixel more each side: the mask is scaled up smoothly, so its edge spreads.
    let (bx0, by0) = ((b.x as f64 - 1.0) * kx, (b.y as f64 - 1.0) * ky);
    let (bx1, by1) = ((b.x + b.w + 1) as f64 * kx, (b.y + b.h + 1) as f64 * ky);
    let (mx, my) = ((bx1 - bx0) * margin, (by1 - by0) * margin);
    let x0 = (bx0 - mx).floor().max(0.0) as usize;
    let y0 = (by0 - my).floor().max(0.0) as usize;
    let x1 = ((bx1 + mx).ceil() as usize).min(w);
    let y1 = ((by1 + my).ceil() as usize).min(h);
    Some(Rect {
        x: x0,
        y: y0,
        w: (x1 - x0).max(1),
        h: (y1 - y0).max(1),
    })
}

/// The size `w × h` is sent at: unchanged when its long side is at most `max_edge`, else
/// scaled down to it (the shape kept).
pub fn send_size(w: usize, h: usize, max_edge: usize) -> (usize, usize) {
    let long = w.max(h).max(1);
    if long <= max_edge {
        return (w.max(1), h.max(1));
    }
    let k = max_edge as f64 / long as f64;
    (
        ((w as f64 * k).round() as usize).max(1),
        ((h as f64 * k).round() as usize).max(1),
    )
}

/// The part of `mask` (the photo's shape, any size) under `rect` of a `w × h` photo, at
/// `out_w × out_h` (bilinear). What the cloud is sent with the crop.
pub fn mask_for(mask: &Gray, w: usize, h: usize, rect: Rect, out_w: usize, out_h: usize) -> Gray {
    let mut out = Gray {
        w: out_w,
        h: out_h,
        data: vec![0.0; out_w * out_h],
    };
    for oy in 0..out_h {
        let py = rect.y as f64 + (oy as f64 + 0.5) * rect.h as f64 / out_h as f64;
        for ox in 0..out_w {
            let px = rect.x as f64 + (ox as f64 + 0.5) * rect.w as f64 / out_w as f64;
            out.data[oy * out_w + ox] = sample(mask, px / w as f64, py / h as f64);
        }
    }
    out
}

/// `mask` at `(u, v)` (0..1 of its width and height), bilinear between pixel centres.
fn sample(mask: &Gray, u: f64, v: f64) -> f32 {
    let x = (u * mask.w as f64 - 0.5).clamp(0.0, (mask.w - 1) as f64);
    let y = (v * mask.h as f64 - 0.5).clamp(0.0, (mask.h - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(mask.w - 1), (y0 + 1).min(mask.h - 1));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let at = |x: usize, y: usize| mask.data[y * mask.w + x];
    let top = at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx;
    let bottom = at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// `mask` feathered inwards over about `radius` pixels: its edge fades from part to full over
/// the inside of the mask, and nothing outside it is ever covered (the result is never more
/// than the mask, so a pixel the mask leaves alone stays untouched). The photo's own border
/// does not fade.
pub fn feathered(mask: &Gray, radius: usize) -> Gray {
    if radius == 0 {
        return mask.clone();
    }
    let d = inner_distance(mask);
    let r = (radius + 1) as f32;
    let data = mask
        .data
        .iter()
        .zip(&d)
        .map(|(&m, &d)| {
            if m <= OFF {
                0.0
            } else {
                let t = (d / r).clamp(0.0, 1.0);
                m.clamp(0.0, 1.0) * t * t * (3.0 - 2.0 * t)
            }
        })
        .collect();
    Gray {
        w: mask.w,
        h: mask.h,
        data,
    }
}

/// Each pixel's distance to the nearest pixel the mask leaves uncovered (0 there), by a
/// two-pass chamfer (1 straight, 1.414 diagonal). Beyond the picture counts as covered.
fn inner_distance(mask: &Gray) -> Vec<f32> {
    let (w, h) = (mask.w, mask.h);
    let mut d: Vec<f32> = mask
        .data
        .iter()
        .map(|&m| if m <= OFF { 0.0 } else { f32::INFINITY })
        .collect();
    const DIAG: f32 = std::f32::consts::SQRT_2;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let mut v = d[i];
            if x > 0 {
                v = v.min(d[i - 1] + 1.0);
            }
            if y > 0 {
                v = v.min(d[i - w] + 1.0);
                if x > 0 {
                    v = v.min(d[i - w - 1] + DIAG);
                }
                if x + 1 < w {
                    v = v.min(d[i - w + 1] + DIAG);
                }
            }
            d[i] = v;
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = y * w + x;
            let mut v = d[i];
            if x + 1 < w {
                v = v.min(d[i + 1] + 1.0);
            }
            if y + 1 < h {
                v = v.min(d[i + w] + 1.0);
                if x + 1 < w {
                    v = v.min(d[i + w + 1] + DIAG);
                }
                if x > 0 {
                    v = v.min(d[i + w - 1] + DIAG);
                }
            }
            d[i] = v;
        }
    }
    d
}

/// How far (in the mask's own pixels) a mask of `w × h` is feathered: 0.3 % of its long side,
/// at least one pixel.
pub fn feather_radius(w: usize, h: usize) -> usize {
    ((w.max(h) as f64 * 0.003).round() as usize).max(1)
}

/// `result` (the cloud's answer for `rect`, at any size) blended into `full` through `mask`
/// (the photo's shape at any size, already feathered with [`feathered`]): every pixel the mask
/// leaves at zero keeps `full`'s value exactly.
pub fn composite(full: &Rgb, result: &Rgb, rect: Rect, mask: &Gray) -> Rgb {
    let mut out = full.clone();
    let part = result.resized(rect.w, rect.h);
    for ry in 0..rect.h {
        let y = rect.y + ry;
        if y >= full.h {
            break;
        }
        let v = (y as f64 + 0.5) / full.h as f64;
        for rx in 0..rect.w {
            let x = rect.x + rx;
            if x >= full.w {
                break;
            }
            let w = sample(mask, (x as f64 + 0.5) / full.w as f64, v).clamp(0.0, 1.0);
            if w <= OFF {
                continue;
            }
            let o = (y * full.w + x) * 3;
            let s = (ry * rect.w + rx) * 3;
            for c in 0..3 {
                let a = full.data[o + c];
                out.data[o + c] = a + (part.data[s + c] - a) * w;
            }
        }
    }
    out
}

/// `result` for the whole photo (a tool without a mask) at `full`'s size.
pub fn replace(full: &Rgb, result: &Rgb) -> Rgb {
    result.resized(full.w, full.h)
}

/// A generative expand's canvas for a `w × h` photo grown to the shape `aspect` (width over
/// height), the photo whole and centred in it: the canvas's size and where the photo sits.
/// An aspect the photo already has (or a narrower one the other way) grows nothing.
pub fn expand_canvas(w: usize, h: usize, aspect: f64) -> (usize, usize, usize, usize) {
    let now = w as f64 / h.max(1) as f64;
    let (cw, ch) = if aspect > now {
        (((h as f64 * aspect).round() as usize).max(w), h)
    } else {
        (w, ((w as f64 / aspect.max(1e-6)).round() as usize).max(h))
    };
    (cw, ch, (cw - w) / 2, (ch - h) / 2)
}

/// The most a canvas drawn in the crop tool grows on one side, as a share of the photo's
/// width or height there.
pub const MAX_MARGIN: f64 = 1.0;

/// A generative expand's canvas for a `w × h` photo grown by `margins` (left, top, right,
/// bottom, each a share of the photo's width or height, 0..[`MAX_MARGIN`]): as the crop
/// tool's "Extend canvas" draws it, the photo wherever the frame leaves it. Like
/// [`expand_canvas`]: the canvas's size and where the photo sits.
pub fn expand_canvas_by(w: usize, h: usize, margins: [f64; 4]) -> (usize, usize, usize, usize) {
    let m = margins.map(|m| {
        if m.is_finite() {
            m.clamp(0.0, MAX_MARGIN)
        } else {
            0.0
        }
    });
    let px = |share: f64, side: usize| (share * side as f64).round() as usize;
    let (left, top) = (px(m[0], w), px(m[1], h));
    (w + left + px(m[2], w), h + top + px(m[3], h), left, top)
}

/// The expanded canvas (`result`, the cloud's answer at any size) at `cw × ch`, with `full`
/// put back exactly at `(ox, oy)`: the photo's own pixels are never the model's.
pub fn expand_back(full: &Rgb, result: &Rgb, cw: usize, ch: usize, ox: usize, oy: usize) -> Rgb {
    let mut out = result.resized(cw, ch);
    for y in 0..full.h.min(ch.saturating_sub(oy)) {
        let w = full.w.min(cw.saturating_sub(ox));
        let from = y * full.w * 3;
        let to = ((oy + y) * cw + ox) * 3;
        out.data[to..to + w * 3].copy_from_slice(&full.data[from..from + w * 3]);
    }
    out
}

/// The tiling for a cloud upscale by `scale`: tiles of `tile` pixels overlapping by 64.
pub fn cloud_tiling(scale: usize, tile: usize) -> Tiling {
    Tiling {
        tile,
        overlap: 64.min(tile / 4),
        scale,
        multiple: 1,
    }
}

/// How many tiles a cloud upscale of a `w × h` picture sends.
pub fn tile_count(w: usize, h: usize, tile: usize) -> usize {
    let t = cloud_tiling(1, tile);
    tiles::starts(w, t.tile, t.overlap).len() * tiles::starts(h, t.tile, t.overlap).len()
}

/// Upscales `img` by `scale` in overlapping tiles, each through `model` (the cloud call),
/// blended where they meet. A tile that comes back at a slightly different size is fitted to
/// the size asked.
pub fn upscale_in_tiles(
    img: &Rgb,
    scale: usize,
    tile: usize,
    progress: &mut dyn FnMut(usize, usize),
    stop: &AtomicBool,
    model: &mut dyn FnMut(&Rgb) -> Result<Rgb, AiError>,
) -> Result<Rgb, AiError> {
    tiles::run(
        img,
        cloud_tiling(scale, tile),
        progress,
        stop,
        &mut |part| {
            let out = model(part)?;
            Ok(out.resized(part.w * scale, part.h * scale))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: usize, h: usize) -> Rgb {
        let mut img = Rgb::new(w, h);
        for (i, v) in img.data.iter_mut().enumerate() {
            *v = ((i * 7919) % 997) as f32 / 997.0;
        }
        img
    }

    /// A mask (`mw × mh`) covering a disc at (cx, cy) of radius r, in mask pixels.
    fn disc(mw: usize, mh: usize, cx: f32, cy: f32, r: f32) -> Gray {
        let mut g = Gray {
            w: mw,
            h: mh,
            data: vec![0.0; mw * mh],
        };
        for y in 0..mh {
            for x in 0..mw {
                if (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) <= r {
                    g.data[y * mw + x] = 1.0;
                }
            }
        }
        g
    }

    #[test]
    fn the_box_holds_the_mask_with_a_margin_inside_the_photo() {
        // A 100 × 50 mask over a 1000 × 500 photo, covering x 40..60, y 20..30.
        let mut m = Gray {
            w: 100,
            h: 50,
            data: vec![0.0; 5000],
        };
        for y in 20..30 {
            for x in 40..60 {
                m.data[y * 100 + x] = 1.0;
            }
        }
        assert_eq!(
            mask_bounds(&m),
            Some(Rect {
                x: 40,
                y: 20,
                w: 20,
                h: 10
            })
        );
        let r = crop_box(&m, 1000, 500, MARGIN).unwrap();
        // The mask's box in photo pixels is 390..610 × 190..310 (one mask pixel grown),
        // plus 15 % of 220 × 120 each side.
        assert_eq!((r.x, r.y), (357, 172));
        assert_eq!((r.x + r.w, r.y + r.h), (643, 328));
        // At the border the box stops at the photo's edge.
        let corner = disc(100, 50, 2.0, 2.0, 3.0);
        let r = crop_box(&corner, 1000, 500, MARGIN).unwrap();
        assert_eq!((r.x, r.y), (0, 0));
        let empty = Gray {
            w: 4,
            h: 4,
            data: vec![0.0; 16],
        };
        assert_eq!(crop_box(&empty, 10, 10, MARGIN), None);
    }

    #[test]
    fn big_crops_are_sent_at_most_2048_on_the_long_side() {
        assert_eq!(send_size(1500, 900, SEND_EDGE), (1500, 900));
        assert_eq!(send_size(6000, 4000, SEND_EDGE), (2048, 1365));
        assert_eq!(send_size(1000, 4096, SEND_EDGE), (500, 2048));
    }

    #[test]
    fn pixels_outside_the_mask_stay_bit_identical() {
        let full = picture(600, 400);
        // The mask at a third of the photo's size, as the painting dialog keeps it.
        let mask = disc(200, 133, 100.0, 66.0, 30.0);
        let rect = crop_box(&mask, full.w, full.h, MARGIN).unwrap();
        let (sw, sh) = send_size(rect.w, rect.h, SEND_EDGE);
        // The cloud answers a flat grey picture at the size it was sent.
        let result = Rgb {
            w: sw,
            h: sh,
            data: vec![0.25; sw * sh * 3],
        };
        let soft = feathered(&mask, feather_radius(mask.w, mask.h));
        let out = composite(&full, &result, rect, &soft);
        assert_eq!((out.w, out.h), (full.w, full.h));
        let mut changed = 0;
        for y in 0..full.h {
            for x in 0..full.w {
                let w = sample(
                    &soft,
                    (x as f64 + 0.5) / full.w as f64,
                    (y as f64 + 0.5) / full.h as f64,
                );
                let i = (y * full.w + x) * 3;
                if w <= 0.0 {
                    for c in 0..3 {
                        assert_eq!(
                            out.data[i + c].to_bits(),
                            full.data[i + c].to_bits(),
                            "({x}, {y}) changed outside the mask"
                        );
                    }
                } else {
                    changed += 1;
                }
            }
        }
        assert!(changed > 0);
        // The middle of the mask is the cloud's.
        let mid = out.at(300, 200);
        assert!(mid.iter().all(|v| (v - 0.25).abs() < 1e-6), "{mid:?}");
        // Well outside the box nothing moved at all.
        assert_eq!(out.at(10, 10), full.at(10, 10));
    }

    #[test]
    fn the_feather_never_reaches_outside_and_fades_inwards() {
        let mask = disc(64, 64, 32.0, 32.0, 20.0);
        let soft = feathered(&mask, 3);
        for (m, s) in mask.data.iter().zip(&soft.data) {
            assert!(*s <= *m + 1e-6);
            if *m == 0.0 {
                assert_eq!(*s, 0.0);
            }
        }
        // Full in the middle, partial at the rim.
        assert!((soft.data[32 * 64 + 32] - 1.0).abs() < 1e-6);
        let rim = soft.data[32 * 64 + 13];
        assert!(rim > 0.0 && rim < 1.0, "{rim}");
        // A thin stroke keeps some of the result.
        let mut line = Gray {
            w: 40,
            h: 40,
            data: vec![0.0; 1600],
        };
        for x in 0..40 {
            line.data[20 * 40 + x] = 1.0;
        }
        assert!(feathered(&line, 3).data[20 * 40 + 20] > 0.1);
        // A mask over the whole picture is full everywhere (the border does not fade).
        let all = Gray {
            w: 8,
            h: 8,
            data: vec![1.0; 64],
        };
        assert!(feathered(&all, 3).data.iter().all(|&v| v == 1.0));
    }

    #[test]
    fn the_mask_sent_is_the_crops_part_at_the_sent_size() {
        let mask = disc(100, 100, 50.0, 50.0, 10.0);
        let rect = crop_box(&mask, 1000, 1000, MARGIN).unwrap();
        let sent = mask_for(&mask, 1000, 1000, rect, 64, 64);
        assert_eq!((sent.w, sent.h), (64, 64));
        assert!(sent.data[32 * 64 + 32] > 0.99, "the middle is covered");
        assert!(sent.data[0] < 0.01, "the margin is not");
    }

    #[test]
    fn a_drawn_canvas_puts_the_photo_where_the_frame_leaves_it() {
        assert_eq!(
            expand_canvas_by(300, 200, [0.1, 0.0, 0.5, 0.25]),
            (480, 250, 30, 0)
        );
        assert_eq!(expand_canvas_by(300, 200, [0.0; 4]), (300, 200, 0, 0));
        // Too much, negative or not a number: held to 0..MAX_MARGIN.
        assert_eq!(
            expand_canvas_by(300, 200, [5.0, -1.0, f64::NAN, 1.0]),
            (600, 400, 300, 0)
        );
        let (cw, ch, ox, oy) = expand_canvas_by(4, 2, [0.5, 0.5, 0.0, 0.0]);
        let full = Rgb {
            w: 4,
            h: 2,
            data: vec![0.25; 4 * 2 * 3],
        };
        let out = expand_back(&full, &Rgb::new(cw, ch), cw, ch, ox, oy);
        assert_eq!((out.w, out.h), (6, 3));
        assert_eq!(out.data[(oy * cw + ox) * 3], 0.25);
        assert_eq!(out.data[0], 0.0);
    }

    #[test]
    fn an_expand_keeps_the_photo_exactly_in_the_middle() {
        assert_eq!(expand_canvas(300, 200, 16.0 / 9.0), (356, 200, 28, 0));
        assert_eq!(expand_canvas(300, 200, 1.0), (300, 300, 0, 50));
        assert_eq!(expand_canvas(300, 200, 1.5), (300, 200, 0, 0));
        let full = picture(300, 200);
        let (cw, ch, ox, oy) = expand_canvas(300, 200, 2.0);
        let result = Rgb {
            w: 200,
            h: 100,
            data: vec![0.9; 200 * 100 * 3],
        };
        let out = expand_back(&full, &result, cw, ch, ox, oy);
        assert_eq!((out.w, out.h), (400, 200));
        for y in 0..200 {
            for x in 0..300 {
                assert_eq!(out.at(ox + x, oy + y), full.at(x, y));
            }
        }
        assert!(
            (out.at(10, 100)[0] - 0.9).abs() < 1e-5,
            "the new edge is the model's"
        );
    }

    #[test]
    fn a_tiled_upscale_has_no_seams() {
        let img = Rgb {
            w: 300,
            h: 200,
            data: vec![0.4; 300 * 200 * 3],
        };
        assert_eq!(tile_count(300, 200, 128), 3 * 2);
        let mut calls = 0;
        let out = upscale_in_tiles(
            &img,
            2,
            128,
            &mut |_, _| {},
            &AtomicBool::new(false),
            &mut |t| {
                calls += 1;
                // A model that answers one pixel short is fitted to the tile.
                Ok(t.resized(t.w * 2 - 1, t.h * 2))
            },
        )
        .unwrap();
        assert_eq!(calls, 6);
        assert_eq!((out.w, out.h), (600, 400));
        assert!(out.data.iter().all(|v| (v - 0.4).abs() < 1e-4));
    }
}
