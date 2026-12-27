//! What a curved edge of glass does to the picture behind it: it bends it inwards, takes its colours
//! apart, and catches the light. Worked out once for a shape that lies still, never frame by frame.
use crate::color::{Color, Palette};
use crate::Rect;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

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

/// How the edge of the glass is cut, and what it does to the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    /// How wide it is on a large piece, in units of the interface.
    pub wide: f32,
    /// How much slower light is in the glass than in the air. At 1 nothing is bent.
    pub index: f32,
    /// How far the colours part, 1 for as much as they do of their own accord here.
    pub parts: f32,
    /// How soft the rim is already, 0 for sharp and 1 for as soft as the edge gets.
    pub soft: f32,
    /// Over how much of the edge it goes over into the middle, 0–1.
    pub joins: f32,
    /// How strong the light on it is, 1 for that of `PLAIN`.
    pub shine: f32,
    /// How far it has come to be as blurred as the middle where that begins to show through, 0–1. The rim stays as it is.
    pub gradual: f32,
}
impl Cut {
    pub const USUAL: Cut = Cut { wide: 30.0, index: 1.5, parts: 0.5, soft: 0.0, joins: 0.1, shine: 0.2, gradual: 0.5 };
    /// Of the glass whose edge nobody sets: around windows, and the beads.
    pub const PLAIN: Cut = Cut { wide: 20.0, index: 1.5, parts: 1.0, soft: 0.0, joins: 0.7, shine: 1.0, gradual: 0.0 };
    /// How wide the edge of a piece of glass is, in units of the interface. A small one has no room for all of it.
    pub fn bevel(&self, w: f32, h: f32) -> f32 {
        let least = w.min(h);
        (least * 0.017 * self.wide).min(least * 0.45).min(self.wide)
    }
    /// Whether such a piece is so low that the edge has all of it. Otherwise next to nothing would be left between the upper edge and the
    /// lower one, and what Windows shows there, which is never quite the same, would be seen as a stripe.
    pub fn whole(&self, w: f32, h: f32) -> bool {
        w.min(h) < 3.0 * self.bevel(w, h)
    }
    /// For blue, green and red. Real glass parts them less; at this size it would not be seen.
    pub fn indices(&self) -> [f32; 3] {
        [0.16, 0.0, -0.14].map(|d| (self.index + d * self.parts).max(1.0))
    }
    /// How far the two pictures for `ring` are blurred, in pixels, of which `k` go on a unit: a little, and then nearly as far as
    /// Windows does it, or just as far.
    pub fn blurs(&self, k: f32) -> [f32; 2] {
        let to = [WINDOWS / 3.6, WINDOWS];
        [0, 1].map(|i| RING[i] * k + (to[i] - RING[i] * k) * self.gradual)
    }
    /// Where the edge is as blurred as it gets, as part of its width.
    pub fn even(&self) -> f32 {
        1.0 - self.joins.min(0.9) * self.gradual
    }
    /// How far in the rim shows what lies behind, in widths of the edge.
    pub fn reach(&self) -> f32 {
        let most = self.indices()[0];
        (0..=STEPS).map(|i| i as f32 / STEPS as f32).map(|t| t + shift(t, most)).fold(1.0, f32::max)
    }
}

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
    pal.through(livelier(c, VIVID))
}
#[inline(always)]
pub fn livelier(c: [f32; 3], by: f32) -> [f32; 3] {
    let grey = 0.114 * c[0] + 0.587 * c[1] + 0.299 * c[2];
    c.map(|v| (grey + (v - grey) * by).clamp(0.0, 1.0))
}

/// How far the picture is blurred at `t` of the way to `Cut::even`, from `rim`, 0 for sharp, to 1, as in the middle. The rim is
/// where the light bends most, and that has to be seen. From there it gets softer over all of
/// the edge, ever more slowly towards the middle, so that no line can be seen.
fn blurred(t: f32, rim: f32) -> f32 {
    1.0 - (1.0 - rim) * (1.0 - t.clamp(0.0, 1.0)).powf(1.5)
}

/// The edge of the glass at `glass`, in pixels of the screen, as a picture of its size with nothing in the
/// middle. `k` is the number of pixels per unit. `steps` is the same picture behind, each time more blurred than before, and
/// `soft` what the middle of the glass shows: blurred still more and already as `seen`. Further in the edge goes from one to
/// the next. Laying the soft picture over the sharp one would not do: lines stay sharp then, and only get fainter.
pub fn edge(glass: Rect, radius: f32, k: f32, steps: &[Behind], soft: &Behind, pal: &Palette) -> Vec<u8> {
    bent(glass, radius, k, steps, Some(soft), pal)
}
/// How far the pictures for `ring` are blurred without `Cut::gradual`, in units of the interface.
const RING: [f32; 2] = [5.0, 18.0];
/// How far Windows blurs what is behind a window: a Gaussian of so many pixels, measured on Windows 11 in pictures of stripes.
const WINDOWS: f32 = 30.0;
/// The same edge for glass that shows what Windows blurs behind it (`FROST`). It ends in that without a line: sharp at the rim, then
/// softer and softer, and while it does it lets through more and more of what is below. `steps`: what is behind, sharp and blurred
/// by each of `Cut::blurs`.
pub fn ring(glass: Rect, radius: f32, k: f32, steps: &[Behind; 3], pal: &Palette) -> Vec<u8> {
    bent(glass, radius, k, steps, None, pal)
}
fn bent(glass: Rect, radius: f32, k: f32, steps: &[Behind], soft: Option<&Behind>, pal: &Palette) -> Vec<u8> {
    let (w, h) = (glass.w.round() as usize, glass.h.round() as usize);
    let mut out = vec![0u8; w * h * 4];
    let (cut, index) = (pal.cut, pal.cut.indices());
    let wide = cut.bevel(glass.w / k, glass.h / k) * k;
    if wide < 2.0 || steps.is_empty() || steps.iter().chain(soft).any(|b| b.w == 0 || b.h == 0) {
        return out;
    }
    let ends = if soft.is_some() { 0.85 } else { 1.0 - cut.joins };
    let whole = soft.is_none() && cut.whole(glass.w / k, glass.h / k);
    // Without a picture that has its colours already, all of them are given theirs here.
    let seen = |c: [f32; 3]| if soft.is_some() { seen(c, pal) } else { frosted(c, pal.dark) };
    let last = if soft.is_some() { steps.len() } else { steps.len() - 1 };
    let shifts: Vec<[f32; 3]> = (0..=STEPS).map(|i| index.map(|n| shift(i as f32 / STEPS as f32, n) * wide)).collect();
    // The line of light on the rim, how far the glass has become what it is in the middle, how much of all this covers what is
    // below, and the light gathered further in, which the glass takes apart like everything else.
    let lights: Vec<([f32; 4], [f32; 3])> = (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let gathered = [0.40, 0.32, 0.24].map(|at: f32| (-((t - at) / 0.13).powi(2)).exp());
            (
                [
                    (-(t * wide / (1.3 * k)).powi(2)).exp(),
                    blurred(t / cut.even(), cut.soft),
                    if whole { 1.0 } else { 1.0 - smooth(ends, 1.0, t) },
                    (mirrored(t, index[1]) - mirrored(1.0, index[1])).max(0.0),
                ],
                gathered,
            )
        })
        .collect();
    let (hx, hy) = (glass.w / 2.0, glass.h / 2.0);
    let r = radius.min(hx).min(hy);
    // Where the middle of the glass is in each picture, and how many of its points go on a pixel.
    let place = |b: &Behind| {
        let (sx, sy) = (b.w as f32 / b.at.w, b.h as f32 / b.at.h);
        ((glass.x + hx - b.at.x) * sx - 0.5, (glass.y + hy - b.at.y) * sy - 0.5, sx, sy)
    };
    let places: Vec<_> = steps.iter().chain(soft).map(place).collect();
    let look = |i: usize, x: f32, y: f32, c: usize| {
        let (ox, oy, sx, sy) = places[i];
        steps.get(i).or(soft).map_or(0.0, |b| b.channel(ox + x * sx, oy + y * sy, c))
    };
    let light = cut.shine * if pal.dark { 0.42 } else { 0.55 };
    for y in 0..h {
        let py = y as f32 + 0.5 - hy;
        let side = hy - py.abs();
        // The glass is tinted through and through, up to its rim.
        let tint = pal.body_at((y as f32 + 0.5) / glass.h);
        let body = [tint.b, tint.g, tint.r];
        for x in 0..w {
            // Everything between the two ends of a line in the middle is flat.
            if !whole && side > wide && x as f32 > wide.max(r) && (x as f32) < glass.w - wide.max(r) {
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
            if deep < -3.0 || deep >= wide && !whole {
                continue;
            }
            let (nx, ny) = (nx * px.signum(), ny * py.signum());
            let t = (deep / wide).clamp(0.0, 1.0);
            let ([near, deep_as, a, back], gathered) = lights[((t * STEPS as f32).round() as usize).min(STEPS)];
            // The two pictures it is between.
            let step = deep_as * last as f32;
            let first = (step as usize).min(last.max(1) - 1);
            let step = step - first as f32;
            let mut low = [0.0f32; 3];
            let mut high = [0.0f32; 3];
            // The picture is squeezed together at the rim, so look at more than one point of it there.
            let parts: &[f32] = if first == 0 { &[-0.33, 0.0, 0.33] } else { &[0.0] };
            for part in parts {
                let d = (deep + part).clamp(0.0, wide);
                let f = d / wide * STEPS as f32;
                let i = (f as usize).min(STEPS - 1);
                for c in 0..3 {
                    let s = shifts[i][c] + (shifts[i + 1][c] - shifts[i][c]) * (f - i as f32);
                    // `deep + part` lies on the way in; the light comes from `s` further on.
                    let to = s + part;
                    low[c] += look(first, px - nx * to, py - ny * to, c);
                    if *part == 0.0 {
                        high[c] = look((first + 1).min(last), px - nx * to, py - ny * to, c);
                    }
                }
            }
            let low = low.map(|v| v / parts.len() as f32);
            let mix = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * step);
            let through = if first + 1 < steps.len() || soft.is_none() { seen(mix(low, high)) } else { mix(seen(low), high) };
            // What stands beside the glass shows in its steep rim.
            let beside = if back > 0.004 { [0, 1, 2].map(|c| look(last, px + nx * wide, py + ny * wide, c)) } else { [0.0; 3] };
            let beside = if soft.is_none() { seen(beside) } else { beside };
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

/// How glass shows what Windows has blurred behind it: how much livelier the colours are, and then of each part `a * v^e + o`. For
/// light glass and for dark. Windows does this with every frame, while nobody knows yet what has come to lie there. So what is
/// closest to the colour of the letters has to be held back from the start: white under dark glass, black under light.
pub const FROST: [(f32, [f32; 3]); 2] = [(1.45, [0.56, 1.0, 0.44]), (1.6, [0.55, 0.75, 0.0])];
/// Windows would not do the second part of that.
static UNTONED: AtomicBool = AtomicBool::new(false);
pub fn untoned() {
    UNTONED.store(true, Relaxed);
}
/// What it does.
pub fn frost(dark: bool) -> (f32, [f32; 3]) {
    let (vivid, tone) = FROST[dark as usize];
    (vivid, if UNTONED.load(Relaxed) { [1.0, 1.0, 0.0] } else { tone })
}
/// One colour (blue, green, red) as that glass shows it.
#[inline(always)]
pub fn frosted(c: [f32; 3], dark: bool) -> [f32; 3] {
    let (vivid, [a, e, o]) = frost(dark);
    // Windows weighs the colours in another way than `livelier`, and the edge has to go over into what it makes of them.
    let grey = 0.072 * c[0] + 0.715 * c[1] + 0.213 * c[2];
    c.map(|v| (grey + (v - grey) * vivid).clamp(0.0, 1.0)).map(|v| (a * v.powf(e) + o).clamp(0.0, 1.0))
}
/// Only the light in the edge of the glass, taken apart into its colours, for glass that shows what is behind it just as it is.
/// Nothing in it depends on what that is, so one picture serves for good. `wide`: the edge, in pixels, of which `k` go on a unit.
pub fn rim(w: usize, h: usize, radius: f32, wide: f32, k: f32, pal: &Palette) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    let (hx, hy) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = radius.min(hx).min(hy);
    let light = pal.cut.shine * if pal.dark { 0.42 } else { 0.55 };
    let index = pal.cut.index;
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5 - hx, y as f32 + 0.5 - hy);
            let (qx, qy) = (px.abs() - hx + r, py.abs() - hy + r);
            let (deep, nx, ny) = if qx > 0.0 && qy > 0.0 {
                let d = qx.hypot(qy);
                (r - d, qx / d, qy / d)
            } else if qx > qy {
                (r - qx, 1.0, 0.0)
            } else {
                (r - qy, 0.0, 1.0)
            };
            if deep < -3.0 || deep >= wide {
                continue;
            }
            let t = (deep / wide).max(0.0);
            let facing = -(nx * px.signum() * 0.55 + ny * py.signum() * 0.835);
            let (struck, left) = (facing.max(0.0).powi(2), (-facing).max(0.0).powi(2));
            let near = (-(t * wide / (1.3 * k)).powi(2)).exp();
            let back = (mirrored(t, index) - mirrored(1.0, index)).max(0.0) * 0.25;
            let end = 1.0 - smooth(0.7, 1.0, t);
            let shine = [0.40, 0.32, 0.24].map(|at: f32| {
                let gathered = (-((t - at) / 0.13).powi(2)).exp();
                ((light * (struck * (0.45 * near + 0.24 * gathered) + left * (0.28 * near + 0.52 * gathered)) + back) * end).min(1.0)
            });
            let at = (y * w + x) * 4;
            for c in 0..3 {
                out[at + c] = (shine[c] * 255.0).round() as u8;
            }
            out[at + 3] = out[at].max(out[at + 1]).max(out[at + 2]);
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
    let indices = Cut::PLAIN.indices();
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
            let glare = mirrored(t, Cut::PLAIN.index) * (0.35 + 0.4 * near.max(far)) * if dark { 0.55 } else { 0.8 };
            let mut col = [0.0f32; 3];
            // Each colour comes from another place, but they share how much they cover.
            let mut alpha = 0.0;
            for c in 0..3 {
                let s = shift(t, indices[c]) * wide * 0.8;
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
        Palette { cut: Cut::PLAIN, ..Palette::new(dark, vivid(rgb(0x3080f0)), 0.0) }
    }
    #[test]
    fn the_edge_is_tinted_like_the_middle() {
        let grey = [128u8, 128, 128, 255].repeat(100);
        let b = Behind { w: 10, h: 10, bgra: &grey, at: rect(0.0, 0.0, 300.0, 200.0) };
        for (dark, shade) in [(true, 0.0), (true, 0.5), (true, 1.0), (false, 0.5), (false, 1.0)] {
            let pal = Palette { cut: Cut::PLAIN, ..Palette::new(dark, vivid(rgb(0x3080f0)), shade) };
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
    /// Whatever moves in there next, nobody has had time to see it, so letters have to stay readable on all of it as it is.
    #[test]
    fn letters_can_be_read_on_whatever_windows_blurs() {
        for dark in [true, false] {
            let pal = Palette::new(dark, vivid(rgb(0x3080f0)), 0.0);
            for c in [0xffffff, 0xf0f0f0, 0x808080, 0x000000, 0xe05030, 0x30a0e0, 0x60c040] {
                let c = rgb(c);
                let [b, g, r] = frosted([c.b, c.g, c.r], dark);
                let shown = Color { r, g, b, a: 1.0 };
                assert!(pal.text.contrast(shown) >= 3.0, "{dark} {}: {}", c.hex(), pal.text.contrast(shown));
            }
        }
    }
    #[test]
    fn the_light_in_the_edge_leaves_the_middle_alone() {
        for dark in [true, false] {
            let out = rim(100, 80, 28.0, 20.0, 1.0, &pal(dark));
            let at = |x: usize, y: usize| <[u8; 4]>::try_from(&out[(y * 100 + x) * 4..][..4]).unwrap();
            assert_eq!(at(50, 40), [0; 4]);
            assert!(at(0, 40)[3] > 0 && at(50, 0)[3] > at(50, 15)[3]);
            // No colour may be stronger than it covers, and the colours part.
            assert!(out.as_chunks::<4>().0.iter().all(|p| p[3] >= p[0].max(p[1]).max(p[2])));
            assert!(out.as_chunks::<4>().0.iter().any(|p| p[0].abs_diff(p[2]) > 20));
        }
    }
    #[test]
    fn the_flat_middle_shows_things_where_they_are() {
        for n in Cut::PLAIN.indices() {
            assert!(shift(1.0, n) < 1e-6);
            // Never outwards, and the more the closer to the rim.
            let all: Vec<f32> = (0..=20).map(|i| shift(i as f32 / 20.0, n)).collect();
            assert!(all.windows(2).all(|p| p[0] >= p[1] && p[1] >= 0.0), "{all:?}");
        }
    }
    #[test]
    fn the_edge_can_be_cut_in_other_ways() {
        let usual = Cut::PLAIN;
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(usual.bevel(400.0, 300.0), 20.0) && near(usual.bevel(200.0, 40.0), 13.6));
        assert_eq!(usual.indices().map(|n| (n * 100.0).round()), [166.0, 150.0, 136.0]);
        assert!((1.5..2.3).contains(&usual.reach()), "{}", usual.reach());
        let wide = Cut { wide: 40.0, ..usual };
        assert!(near(wide.bevel(400.0, 300.0), 40.0) && near(wide.bevel(200.0, 40.0), 18.0), "a small piece is never all edge");
        // As in air, nothing is bent, and there are no colours without a difference between them.
        let air = Cut { index: 1.0, parts: 0.0, ..usual };
        assert_eq!(air.indices(), [1.0; 3]);
        assert!(shift(0.3, 1.0) < 1e-6 && air.reach() <= 1.001);
        assert!(Cut { index: 2.2, parts: 2.0, ..usual }.reach() > usual.reach());
        // Soft from the rim on, and never harder further in.
        assert!(near(blurred(0.0, 0.0), 0.0) && near(blurred(0.0, 0.4), 0.4) && near(blurred(1.0, 0.4), 1.0));
        // Every one of them is seen in the picture.
        let px: Vec<u8> = (0..300 * 200).flat_map(|i| if (i % 300 / 20 + i / 300 / 20) % 2 == 0 { [230, 120, 40, 255] } else { [30, 60, 200, 255] }).collect();
        let b = Behind { w: 300, h: 200, bgra: &px, at: rect(0.0, 0.0, 300.0, 200.0) };
        let flat = plain(rgb(0x808080));
        let grey = Behind { w: 1, h: 1, bgra: &flat, at: b.at };
        let of = |cut: Cut| ring(rect(40.0, 30.0, 220.0, 140.0), 24.0, 1.0, &[b, grey, grey], &Palette { cut, ..pal(true) });
        let is = of(usual);
        for cut in [
            Cut { wide: 30.0, ..usual },
            Cut { index: 1.2, ..usual },
            Cut { parts: 0.0, ..usual },
            Cut { soft: 0.5, ..usual },
            Cut { joins: 1.0, ..usual },
            Cut { shine: 0.0, ..usual },
            Cut { gradual: 1.0, ..usual },
        ] {
            let n = of(cut).iter().zip(&is).filter(|(a, b)| a.abs_diff(**b) > 3).count();
            assert!(n > 1500, "{cut:?}: {n}");
        }
    }
    /// Where the middle begins to show through, lines behind the edge have to be as soft as Windows makes them there.
    #[test]
    fn the_blur_grows_until_it_is_that_of_the_middle() {
        let of = |gradual: f32| Cut { gradual, ..Cut::USUAL };
        assert_eq!((of(0.0).blurs(1.25), of(0.0).even()), ([6.25, 22.5], 1.0), "without it nothing changes");
        for k in [1.0, 1.25, 2.0] {
            assert!((of(1.0).blurs(k)[1] - 30.0).abs() < 1e-3, "Windows does not care how large everything is");
        }
        let at = |gradual: f32, t: f32| blurred(t / of(gradual).even(), 0.0);
        for t in [0.3, 0.6, 0.9] {
            assert!(at(0.0, t) < at(0.5, t) && at(0.5, t) < at(1.0, t));
        }
        assert!(at(1.0, 0.0) < 1e-6 && at(1.0, 0.901) > 0.999 && at(0.0, 0.9) < 0.97);
        let all: Vec<f32> = (0..=50).map(|i| at(1.0, i as f32 / 50.0)).collect();
        assert!(all.windows(2).all(|p| p[1] >= p[0] && p[1] - p[0] < 0.04), "and that by and by: {all:?}");
    }
    #[test]
    fn blue_is_bent_more_than_red() {
        for i in 1..10 {
            let t = i as f32 / 12.0;
            let [blue, green, red] = Cut::PLAIN.indices();
            assert!(shift(t, blue) > shift(t, green) && shift(t, green) > shift(t, red));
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
    /// What Windows shows in the middle is not known here, but it has the colours of `frosted`, and that is where the ring must arrive.
    #[test]
    fn the_ring_goes_over_into_what_windows_blurs() {
        let px = plain(rgb(0xd07040)).repeat(100);
        let b = Behind { w: 10, h: 10, bgra: &px, at: rect(0.0, 0.0, 400.0, 300.0) };
        for dark in [true, false] {
            let pal = pal(dark);
            let glass = rect(50.0, 50.0, 300.0, 200.0);
            let out = ring(glass, 24.0, 1.0, &[b; 3], &pal);
            let c = rgb(0xd07040);
            let [b, g, r] = frosted([c.b, c.g, c.r], dark);
            let at = |y: usize| &out[(y * 300 + 150) * 4..][..4];
            assert_eq!((at(0)[3], at(5)[3], at(100)[3]), (255, 255, 0), "whole at the rim, nothing in the middle");
            let all: Vec<u8> = (0..21).map(|y| at(200 - 1 - y)[3]).collect();
            assert!(all.windows(2).all(|p| p[0] >= p[1] && p[0] - p[1] < 50), "it lets go by and by: {all:?}");
            for y in [13, 15, 17] {
                let (p, tint) = (at(y), pal.body_at((y as f32 + 0.5) / 200.0));
                let a = p[3] as f32 / 255.0;
                for (i, (v, t)) in [(b, tint.b), (g, tint.g), (r, tint.r)].into_iter().enumerate() {
                    let want = (v + (t - v) * tint.a) * 255.0;
                    assert!((p[i] as f32 / a - want).abs() < 22.0, "{dark} {y}: {p:?} for {want}");
                }
            }
        }
    }
    /// Between the upper edge and the lower one of something as low as the bar there was a stripe of what Windows shows.
    #[test]
    fn a_low_piece_has_no_stripe_in_its_middle() {
        let (w, h) = (400usize, 200usize);
        // White above, nearly black below, and something coloured in between.
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                plain(if i / w < 88 {
                    rgb(0xf4f4f4)
                } else if i % w < 190 {
                    rgb(0xb06030)
                } else {
                    rgb(0x101418)
                })
            })
            .collect();
        let b = Behind { w: w as u32, h: h as u32, bgra: &px, at: rect(0.0, 0.0, w as f32, h as f32) };
        let soft = {
            // Blurred up and down, and then along.
            let mut p: Vec<f32> = px.iter().map(|v| *v as f32).collect();
            for (n, step) in [(h, w * 4), (w, 4)] {
                let q = p.clone();
                for i in 0..p.len() {
                    let at = i / step % n;
                    let near = |o: isize| q[(i as isize + ((at as isize + o).clamp(0, n as isize - 1) - at as isize) * step as isize) as usize];
                    p[i] = (-40..=40).map(near).sum::<f32>() / 81.0;
                }
            }
            p.into_iter().map(|v| v.round() as u8).collect::<Vec<_>>()
        };
        let s = Behind { bgra: &soft, ..b };
        for k in [1.0, 1.25, 1.5, 2.0] {
            for tall in [24.0f32, 34.0, 40.0, 46.0, 56.0] {
                let tall = (tall * k).round();
                let glass = rect(60.0, (100.0 - tall / 2.0).round(), 260.0, tall);
                for dark in [true, false] {
                    let pal = Palette { cut: Cut::USUAL, ..pal(dark) };
                    let out = ring(glass, tall / 2.0, k, &[b, s, s], &pal);
                    let n = tall as usize;
                    for x in [70usize, 130, 200] {
                        let at = |y: usize| &out[(y * 260 + x) * 4..][..4];
                        assert!((0..n).all(|y| at(y)[3] == 255), "nothing shows through at {x} of {glass:?}");
                        // Near the middle it never bends twice within a few points.
                        for y in n * 2 / 5..n * 3 / 5 {
                            for c in 0..3 {
                                let v = |y: usize| at(y)[c] as i32;
                                assert!((v(y - 1) + v(y + 1) - 2 * v(y)).abs() <= 4, "{k} {tall} {dark}, {x} {y}: {} {} {}", v(y - 1), v(y), v(y + 1));
                            }
                        }
                    }
                }
            }
        }
        // Panels keep what Windows shows, and so does anything with an edge narrow enough.
        assert!(!Cut::USUAL.whole(400.0, 300.0) && !Cut::USUAL.whole(320.0, 96.0) && Cut::USUAL.whole(400.0, 40.0));
        assert!(!Cut { wide: 10.0, ..Cut::USUAL }.whole(400.0, 40.0));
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
