//! What a curved edge of glass does to the picture behind it: it bends it inwards, takes its colours
//! apart, and catches the light. Worked out once for a shape that lies still, never frame by frame.
use crate::color::{Color, Palette};
use crate::Rect;

/// A picture of what lies behind, premultiplied BGRA. `at` is the part of the screen it shows, in pixels.
#[derive(Clone, Copy)]
pub struct Behind<'a> {
    pub w: u32,
    pub h: u32,
    pub bgra: &'a [u8],
    pub at: Rect,
}

impl Behind<'_> {
    /// Between the four nearest points; at the edges of the picture it goes on as it ends.
    /// `x` and `y` are in points of the picture.
    #[inline(always)]
    pub fn channel(&self, x: f32, y: f32, c: usize) -> f32 {
        let u = x.max(0.0).min((self.w - 1) as f32);
        let v = y.max(0.0).min((self.h - 1) as f32);
        let (x0, y0) = (u as usize, v as usize);
        let (x1, y1) = ((x0 + 1).min(self.w as usize - 1), (y0 + 1).min(self.h as usize - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let p = |x: usize, y: usize| self.bgra[(y * self.w as usize + x) * 4 + c] as f32;
        let (top, bottom) = (p(x0, y0) + (p(x1, y0) - p(x0, y0)) * fx, p(x0, y1) + (p(x1, y1) - p(x0, y1)) * fx);
        (top + (bottom - top) * fy) / 255.0
    }
}

/// How wide the curved edge of a piece of glass is, in units of the interface.
pub fn bevel(w: f32, h: f32) -> f32 {
    (w.min(h) * 0.34).min(20.0)
}

/// Blue, green and red are slowed down differently. Real glass parts them less; at this size it would not be seen.
const INDEX: [f32; 3] = [1.66, 1.50, 1.36];
/// How thick the glass is under its curved edge, in widths of that edge.
const THICK: f32 = 1.5;
/// Steps of the tables, from the rim to where the glass is flat.
const STEPS: usize = 128;

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far inwards the picture is seen at `t` of the way over the edge, in widths of the edge. The profile is a
/// superellipse, steep outside and without a crease where it becomes flat; the rest is Snell's law.
fn shift(t: f32, index: f32) -> f32 {
    let t = t.clamp(0.004, 1.0);
    let u = 1.0 - t;
    let rest = 1.0 - u.powi(4);
    let height = rest.powf(0.25);
    let slope = u.powi(3) / rest.powf(0.75);
    let into = slope.atan();
    let bent = (into.sin() / index).asin();
    (into - bent).tan() * (height + THICK)
}

/// How much of the light that falls on the edge from straight above comes back instead of going through, after Fresnel (in
/// Schlick's form): next to nothing where the glass is flat, all of it where it stands upright.
fn mirrored(t: f32, index: f32) -> f32 {
    let u = 1.0 - t.clamp(0.004, 1.0);
    let into = (u.powi(3) / (1.0 - u.powi(4)).powf(0.75)).atan();
    let least = ((index - 1.0) / (index + 1.0)).powi(2);
    least + (1.0 - least) * (1.0 - into.cos()).powi(5)
}

/// How much livelier than the picture behind the glass shows its colours.
pub const VIVID: f32 = 1.25;
/// One colour (blue, green, red) of the picture behind as it is seen through the glass.
#[inline(always)]
pub fn seen(c: [f32; 3], pal: &Palette) -> [f32; 3] {
    let grey = 0.114 * c[0] + 0.587 * c[1] + 0.299 * c[2];
    pal.through(c.map(|v| (grey + (v - grey) * VIVID).clamp(0.0, 1.0)))
}

/// How far the picture is blurred at `t` of the way over the edge, from 0, sharp, to 1, as in the middle. The rim is where the
/// light bends most, and that has to be seen. From there it gets softer over all of
/// the edge, ever more slowly towards the middle, so that no line can be seen.
fn blurred(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powf(1.5)
}

/// The edge of the glass at `glass`, in pixels of the screen, as a picture of its size with nothing in the
/// middle. `k` is the number of pixels per unit. `steps` is the same picture behind, each time more blurred than before, and
/// `soft` what the middle of the glass shows: blurred still more and already as `seen`. Further in the edge goes from one to
/// the next. Laying the soft picture over the sharp one would not do: lines stay sharp then, and only get fainter.
pub fn edge(glass: Rect, radius: f32, k: f32, steps: &[Behind], soft: &Behind, pal: &Palette) -> Vec<u8> {
    let (w, h) = (glass.w.round() as usize, glass.h.round() as usize);
    let mut out = vec![0u8; w * h * 4];
    let wide = bevel(glass.w / k, glass.h / k) * k;
    if wide < 2.0 || steps.is_empty() || steps.iter().chain([soft]).any(|b| b.w == 0 || b.h == 0) {
        return out;
    }
    let shifts: Vec<[f32; 3]> = (0..=STEPS).map(|i| INDEX.map(|n| shift(i as f32 / STEPS as f32, n) * wide)).collect();
    // The line of light on the rim, how far the glass has become what it is in the middle, how much of all this covers what is
    // below, and the light gathered further in, which the glass takes apart like everything else.
    let lights: Vec<([f32; 4], [f32; 3])> = (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let gathered = [0.40, 0.32, 0.24].map(|at: f32| (-((t - at) / 0.13).powi(2)).exp());
            ([(-(t * wide / (1.3 * k)).powi(2)).exp(), blurred(t), 1.0 - smooth(0.85, 1.0, t), (mirrored(t, INDEX[1]) - mirrored(1.0, INDEX[1])).max(0.0)], gathered)
        })
        .collect();
    let (hx, hy) = (glass.w / 2.0, glass.h / 2.0);
    let r = radius.min(hx).min(hy);
    // Where the middle of the glass is in each picture, and how many of its points go on a pixel.
    let place = |b: &Behind| {
        let (sx, sy) = (b.w as f32 / b.at.w, b.h as f32 / b.at.h);
        ((glass.x + hx - b.at.x) * sx - 0.5, (glass.y + hy - b.at.y) * sy - 0.5, sx, sy)
    };
    let places: Vec<_> = steps.iter().chain([soft]).map(place).collect();
    let look = |i: usize, x: f32, y: f32, c: usize| {
        let (ox, oy, sx, sy) = places[i];
        steps.get(i).unwrap_or(soft).channel(ox + x * sx, oy + y * sy, c)
    };
    let light = if pal.dark { 0.42 } else { 0.55 };
    for y in 0..h {
        let py = y as f32 + 0.5 - hy;
        let side = hy - py.abs();
        // The glass is tinted through and through, up to its rim.
        let tint = pal.body_at((y as f32 + 0.5) / glass.h);
        let body = [tint.b, tint.g, tint.r];
        for x in 0..w {
            // Everything between the two ends of a line in the middle is flat.
            if side > wide && x as f32 > wide.max(r) && (x as f32) < glass.w - wide.max(r) {
                continue;
            }
            let px = x as f32 + 0.5 - hx;
            let (qx, qy) = (px.abs() - hx + r, py.abs() - hy + r);
            let (deep, nx, ny) = if qx > 0.0 && qy > 0.0 {
                let d = qx.hypot(qy);
                (r - d, qx / d, qy / d)
            } else if qx > qy {
                (r - qx, 1.0, 0.0)
            } else {
                (r - qy, 0.0, 1.0)
            };
            // It goes on a little beyond the outline, for the compositor cuts it out.
            if deep < -3.0 || deep >= wide {
                continue;
            }
            let (nx, ny) = (nx * px.signum(), ny * py.signum());
            let t = (deep / wide).max(0.0);
            let ([near, deep_as, a, back], gathered) = lights[((t * STEPS as f32).round() as usize).min(STEPS)];
            // The two pictures it is between.
            let step = deep_as * steps.len() as f32;
            let first = (step as usize).min(steps.len() - 1);
            let step = step - first as f32;
            let mut low = [0.0f32; 3];
            let mut high = [0.0f32; 3];
            // The picture is squeezed together at the rim, so look at more than one point of it there.
            let parts: &[f32] = if first == 0 { &[-0.33, 0.0, 0.33] } else { &[0.0] };
            for part in parts {
                let d = (deep + part).max(0.0);
                let f = d / wide * STEPS as f32;
                let i = (f as usize).min(STEPS - 1);
                for c in 0..3 {
                    let s = shifts[i][c] + (shifts[i + 1][c] - shifts[i][c]) * (f - i as f32);
                    // `deep + part` lies on the way in; the light comes from `s` further on.
                    let to = s + part;
                    low[c] += look(first, px - nx * to, py - ny * to, c);
                    if *part == 0.0 {
                        high[c] = look(first + 1, px - nx * to, py - ny * to, c);
                    }
                }
            }
            let low = low.map(|v| v / parts.len() as f32);
            let mix = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * step);
            let through = if first + 1 < steps.len() { seen(mix(low, high), pal) } else { mix(seen(low, pal), high) };
            // What stands beside the glass shows in its steep rim.
            let beside = [0, 1, 2].map(|c| if back > 0.004 { look(steps.len(), px + nx * wide, py + ny * wide, c) } else { 0.0 });
            // Light from the upper left. It strikes the edge there, and leaves on the far side after crossing the glass.
            let facing = -(nx * 0.55 + ny * 0.835);
            let (struck, left) = (facing.max(0.0).powi(2), (-facing).max(0.0).powi(2));
            let at = (y * w + x) * 4;
            for c in 0..3 {
                let v = through[c];
                let v = v + (body[c] - v) * tint.a;
                let v = v + (beside[c] - v) * back * 0.8;
                let shine = light * (struck * (0.45 * near + 0.14 * gathered[c]) + left * (0.28 * near + 0.44 * gathered[c]));
                let v = v + (1.0 - v) * shine.min(1.0);
                out[at + c] = (v * a * 255.0).round() as u8;
            }
            out[at + 3] = (a * 255.0).round() as u8;
        }
    }
    out
}

/// What runs behind a bead: a bar as thick as this, of one colour up to the middle of the bead and of another after it.
#[derive(Clone, Copy, PartialEq)]
pub struct Bar {
    pub thick: f32,
    pub done: Color,
    pub left: Color,
}
/// A bead of clear glass of `w`×`h` pixels with round ends, held over a bar. It is curved nearly to its middle, so it bends the
/// bar towards its ends and takes its colours apart there. The bar ends in the middle of the bead wherever that is, so one
/// picture serves for as long as it is held. Premultiplied BGRA.
pub fn bead(w: f32, h: f32, bar: Option<Bar>, dark: bool) -> Vec<u8> {
    let (iw, ih) = (w.round() as usize, h.round() as usize);
    let mut out = vec![0u8; iw * ih * 4];
    let (hx, hy) = (w / 2.0, h / 2.0);
    let r = hy.min(hx);
    let wide = r * 0.8;
    let part = |c: Color, i: usize| [c.b, c.g, c.r][i];
    for y in 0..ih {
        for x in 0..iw {
            let (px, py) = (x as f32 + 0.5 - hx, y as f32 + 0.5 - hy);
            let qx = (px.abs() - hx + r).max(0.0) * px.signum();
            let d = qx.hypot(py).max(1e-3);
            let (deep, nx, ny) = (r - d, qx / d, py / d);
            let cover = (deep + 0.5).clamp(0.0, 1.0);
            if cover == 0.0 {
                continue;
            }
            let t = (deep / wide).clamp(0.0, 1.0);
            // The clear body, a little lighter where the light gathers on the far side.
            let far = (nx * 0.35 + ny * 0.94).max(0.0);
            let near = (-(nx * 0.35 + ny * 0.94)).max(0.0);
            let base = if dark { 0.07 } else { 0.20 } + (1.0 - t).powi(2) * far * if dark { 0.16 } else { 0.35 };
            let glare = mirrored(t, INDEX[1]) * (0.35 + 0.4 * near.max(far)) * if dark { 0.55 } else { 0.8 };
            let mut col = [0.0f32; 3];
            // Each colour comes from another place, but they share how much they cover.
            let mut alpha = 0.0;
            for c in 0..3 {
                let s = shift(t, INDEX[c]) * wide * 0.8;
                let (sx, sy) = (px - nx * s, py - ny * s);
                let mut v = base;
                if let Some(b) = bar {
                    // The end is round.
                    let tip = b.thick / 2.0;
                    let on = (tip - sy.abs() + 0.5).clamp(0.0, 1.0);
                    let done = (tip - (sx + tip).max(0.0).hypot(sy) + 0.5).clamp(0.0, 1.0);
                    let rest = b.left.a * on;
                    v = v * (1.0 - rest) + part(b.left, c) * rest;
                    let full = b.done.a * done;
                    v = v * (1.0 - full) + part(b.done, c) * full;
                    alpha += (1.0 - (1.0 - base) * (1.0 - rest) * (1.0 - full)) / 3.0;
                } else {
                    alpha += base / 3.0;
                }
                col[c] = v;
            }
            let at = (y * iw + x) * 4;
            let a = alpha + (1.0 - alpha) * glare;
            for c in 0..3 {
                let v = col[c].min(alpha) + (1.0 - col[c].min(alpha)) * glare;
                out[at + c] = (v.min(a) * cover * 255.0).round() as u8;
            }
            out[at + 3] = (a * cover * 255.0).round() as u8;
        }
    }
    out
}

/// A picture in one colour, for where there is nothing else to see.
pub fn plain(c: Color) -> [u8; 4] {
    [c.b, c.g, c.r, 1.0].map(|v| (v * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{rgb, vivid};
    use crate::rect;

    fn pal(dark: bool) -> Palette {
        Palette::new(dark, vivid(rgb(0x3080f0)), 0.0)
    }
    #[test]
    fn the_edge_is_tinted_like_the_middle() {
        let grey = [128u8, 128, 128, 255].repeat(100);
        let b = Behind { w: 10, h: 10, bgra: &grey, at: rect(0.0, 0.0, 300.0, 200.0) };
        for (dark, shade) in [(true, 0.0), (true, 0.5), (true, 1.0), (false, 0.5), (false, 1.0)] {
            let pal = Palette::new(dark, vivid(rgb(0x3080f0)), shade);
            let soft: Vec<u8> = seen([128.0 / 255.0; 3], &pal).into_iter().chain([1.0]).map(|v| (v * 255.0).round() as u8).collect::<Vec<_>>().repeat(100);
            let s = Behind { w: 10, h: 10, bgra: &soft, at: b.at };
            let out = edge(rect(50.0, 50.0, 200.0, 100.0), 20.0, 1.0, &[b, b, b, b], &s, &pal);
            // On the left, half way down, where no light gathers: from close to the rim to where the middle takes over.
            for x in [4usize, 8, 12, 16] {
                let t = pal.body_at(0.505);
                let at = (50 * 200 + x) * 4;
                let a = out[at + 3] as f32 / 255.0;
                let want = soft[1] as f32 + (t.g * 255.0 - soft[1] as f32) * t.a;
                assert!((out[at + 1] as f32 / a - want).abs() < 34.0, "{dark} {shade} {x}: {} for {want}", out[at + 1] as f32 / a);
            }
        }
    }
    /// The compositor softens the outline. Whatever it finds there must be all there, and no darker than the glass beside it.
    #[test]
    fn round_corners_are_whole_past_the_outline() {
        let glass = rect(50.0, 50.0, 200.0, 100.0);
        for colour in [0xffffff, 0xffe020, 0x20ff40, 0xff60c0] {
            let all = plain(rgb(colour)).repeat(100);
            let b = Behind { w: 10, h: 10, bgra: &all, at: rect(0.0, 0.0, 300.0, 200.0) };
            for dark in [true, false] {
                let pal = pal(dark);
                let c = rgb(colour);
                let soft: Vec<u8> = seen([c.b, c.g, c.r], &pal).into_iter().chain([1.0]).map(|v| (v * 255.0).round() as u8).collect::<Vec<_>>().repeat(100);
                let out = edge(glass, 28.0, 1.0, &[b, b, b, b], &Behind { w: 10, h: 10, bgra: &soft, at: b.at }, &pal);
                let sum = |p: &[u8]| p[..3].iter().map(|v| *v as i32).sum::<i32>();
                for corner in 0..4 {
                    for step in 0..=20 {
                        let turn = step as f32 / 20.0 * std::f32::consts::FRAC_PI_2;
                        let at = |r: f32| {
                            let (x, y) = (28.0 - r * turn.cos(), 28.0 - r * turn.sin());
                            let (x, y) = (if corner & 1 == 0 { x } else { 200.0 - x }, if corner & 2 == 0 { y } else { 100.0 - y });
                            let (x, y) = ((x.max(0.0) as usize).min(199), (y.max(0.0) as usize).min(99));
                            &out[(y * 200 + x) * 4..][..4]
                        };
                        let (on, inside) = (at(28.5), at(24.0));
                        assert_eq!(on[3], 255, "{colour:x} {dark} corner {corner} step {step}");
                        assert!(sum(on) > sum(inside) - 60, "{colour:x} {dark} corner {corner} step {step}: {on:?} beside {inside:?}");
                    }
                }
            }
        }
    }
    #[test]
    fn the_flat_middle_shows_things_where_they_are() {
        for n in INDEX {
            assert!(shift(1.0, n) < 1e-6);
            // Never outwards, and the more the closer to the rim.
            let all: Vec<f32> = (0..=20).map(|i| shift(i as f32 / 20.0, n)).collect();
            assert!(all.windows(2).all(|p| p[0] >= p[1] && p[1] >= 0.0), "{all:?}");
        }
    }
    #[test]
    fn blue_is_bent_more_than_red() {
        for i in 1..10 {
            let t = i as f32 / 12.0;
            assert!(shift(t, INDEX[0]) > shift(t, INDEX[1]) && shift(t, INDEX[1]) > shift(t, INDEX[2]));
        }
    }
    #[test]
    fn only_the_edge_is_painted_and_grey_stays_grey() {
        let grey = plain(rgb(0x808080)).repeat(64 * 16);
        let glass = rect(100.0, 50.0, 300.0, 60.0);
        let all = Behind { w: 64, h: 16, bgra: &grey, at: rect(0.0, 0.0, 640.0, 160.0) };
        let out = edge(glass, 24.0, 1.0, &[all], &all, &pal(true));
        let at = |x: usize, y: usize| &out[(y * 300 + x) * 4..][..4];
        assert_eq!(out.len(), 300 * 60 * 4);
        assert_eq!(at(150, 30), [0; 4], "the middle is left alone");
        assert_eq!(at(0, 0), [0; 4], "nothing outside the corner");
        assert_eq!(at(150, 1)[3], 255);
        let p = at(299, 30);
        assert!(p[0].abs_diff(p[2]) < 12, "one colour cannot be taken apart: {p:?}");
        assert!(out.chunks(4).all(|p| p[..3].iter().all(|c| *c <= p[3])), "premultiplied");
    }
    #[test]
    fn a_line_behind_the_edge_is_moved_and_gets_coloured_seams() {
        // White on the left, black on the right, seen through the left end of a bar.
        let (w, h) = (200u32, 100u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| if i % w < 57 { [255; 4] } else { [0, 0, 0, 255] }).collect();
        let behind = Behind { w, h, bgra: &px, at: rect(0.0, 0.0, 200.0, 100.0) };
        let out = edge(rect(40.0, 20.0, 150.0, 60.0), 10.0, 1.0, &[behind], &behind, &pal(true));
        let row: Vec<&[u8]> = out[30 * 150 * 4..][..18 * 4].chunks(4).collect();
        // Straight through it would be white here. The bent light comes from the dark side.
        assert!(row[1][1] < 128, "{row:?}");
        assert!(row.iter().any(|p| p[0].abs_diff(p[2]) > 40), "{row:?}");
    }
    #[test]
    fn the_edge_ends_as_the_middle_begins() {
        let (sharp, soft) = (plain(rgb(0xff2010)), plain(rgb(0x2040c0)));
        let one = |px| Behind { w: 1, h: 1, bgra: px, at: rect(0.0, 0.0, 300.0, 100.0) };
        let out = edge(rect(0.0, 0.0, 300.0, 100.0), 20.0, 1.0, &[one(&sharp)], &one(&soft), &pal(true));
        let at = |y: usize| &out[(y * 300 + 150) * 4..][..4];
        assert!(at(1)[2] > at(1)[0], "the rim is nearly sharp: {:?}", at(1));
        // Still opaque, and nearly the colour of the middle. The rest of the way it fades into it.
        assert_eq!(at(16)[3], 255);
        assert!((0..3).all(|c| at(16)[c].abs_diff(soft[c]) < 18), "{:?} {soft:?}", at(16));
        // And no step anywhere on the way there, once the light on the rim is past.
        let fall = (4..18).map(|y| at(y)[2].abs_diff(at(y + 1)[2])).max().unwrap();
        assert!(fall < 32, "{fall}");
    }
    #[test]
    fn glass_mirrors_where_it_is_steep() {
        assert!((mirrored(1.0, 1.5) - 0.04).abs() < 1e-3);
        let all: Vec<f32> = (0..=20).map(|i| mirrored(i as f32 / 20.0, 1.5)).collect();
        assert!(all.windows(2).all(|p| p[0] >= p[1]) && all[0] > 0.5, "{all:?}");
    }
    #[test]
    fn a_bead_is_clear_and_bends_the_bar_at_its_ends() {
        let bar = Bar { thick: 8.0, done: rgb(0x2080ff), left: Color::BLACK.alpha(0.2) };
        let (w, h) = (90usize, 60usize);
        let px = bead(w as f32, h as f32, Some(bar), true);
        let at = |x: usize, y: usize| &px[(y * w + x) * 4..][..4];
        assert!(px.chunks(4).all(|p| p[..3].iter().all(|c| *c <= p[3])), "premultiplied");
        assert_eq!(at(0, 0), [0; 4]);
        assert!(at(40, 30).iter().zip([255u8, 128, 32, 255]).all(|(a, b)| a.abs_diff(b) < 8), "the bar as it is, up to the middle: {:?}", at(40, 30));
        assert!(at(60, 30)[3] < 90, "and clear after it: {:?}", at(60, 30));
        assert!(at(45, 45)[3] < 60, "{:?}", at(45, 45));
        // Near the end the bar is seen higher and lower than it is.
        assert!((0..20).any(|x| at(x, 22)[0] > 150), "{:?}", (0..20).map(|x| at(x, 22)[0]).collect::<Vec<_>>());
        for (w, h) in [(0.0, 0.0), (1.0, 1.0), (3.0, 40.0)] {
            assert_eq!(bead(w, h, None, false).len(), (w * h * 4.0) as usize);
        }
    }
    #[test]
    fn no_shape_is_too_small() {
        let px = [255u8; 4];
        let behind = Behind { w: 1, h: 1, bgra: &px, at: rect(0.0, 0.0, 10.0, 10.0) };
        for (w, h) in [(0.0, 0.0), (1.0, 40.0), (3.0, 3.0), (40.0, 6.0), (24.0, 24.0)] {
            assert_eq!(edge(rect(0.0, 0.0, w, h), 24.0, 1.5, &[behind], &behind, &pal(false)).len(), (w * h * 4.0) as usize);
        }
    }
    /// `cargo test --release -p smooth-shapes -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_long_it_takes() {
        let px = vec![120u8; 1280 * 720 * 4];
        let behind = Behind { w: 1280, h: 720, bgra: &px, at: rect(0.0, 0.0, 2560.0, 1440.0) };
        for (name, w, h) in [("island", 420.0, 66.0), ("panel", 576.0, 1030.0), ("settings", 1320.0, 930.0)] {
            let t = std::time::Instant::now();
            for _ in 0..20 {
                std::hint::black_box(edge(rect(300.0, 200.0, w, h), 36.0, 1.5, &[behind; 4], &behind, &pal(true)));
            }
            println!("{name}: {:.2} ms", t.elapsed().as_secs_f64() * 50.0);
        }
    }
}
