//! Colours: the accent taken from the wallpaper and the palettes built from it.
use crate::optics::Cut;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const fn rgb(hex: u32) -> Color {
    Color { r: ((hex >> 16) & 255) as f32 / 255.0, g: ((hex >> 8) & 255) as f32 / 255.0, b: (hex & 255) as f32 / 255.0, a: 1.0 }
}

impl Color {
    pub const WHITE: Color = rgb(0xffffff);
    pub const BLACK: Color = rgb(0);
    pub const fn alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }
    pub fn mix(self, o: Color, t: f32) -> Color {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Color { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
    pub fn luminance(self) -> f32 {
        let f = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(self.r) + 0.7152 * f(self.g) + 0.0722 * f(self.b)
    }
    pub fn contrast(self, o: Color) -> f32 {
        let (a, b) = (self.luminance(), o.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    pub fn hsl(self) -> (f32, f32, f32) {
        let (mx, mn) = (self.r.max(self.g).max(self.b), self.r.min(self.g).min(self.b));
        let (l, d) = ((mx + mn) / 2.0, mx - mn);
        if d < 1e-5 {
            return (0.0, 0.0, l);
        }
        let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5);
        let h = if mx == self.r {
            ((self.g - self.b) / d).rem_euclid(6.0)
        } else if mx == self.g {
            (self.b - self.r) / d + 2.0
        } else {
            (self.r - self.g) / d + 4.0
        };
        (h * 60.0, s.min(1.0), l)
    }
    pub fn from_hsl(h: f32, s: f32, l: f32) -> Color {
        let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let hp = h.rem_euclid(360.0) / 60.0;
        let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r, g, b) = match hp as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = l - c / 2.0;
        Color { r: r + m, g: g + m, b: b + m, a: 1.0 }
    }
    pub fn hex(self) -> String {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", q(self.r), q(self.g), q(self.b))
    }
    pub fn parse(s: &str) -> Option<Color> {
        let h = s.trim().trim_start_matches('#');
        (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().map(rgb)
    }
}

/// The hue covering the most of an image, weighted towards colours that read as colours.
/// `None` for a grey image.
pub fn accent(rgba: &[u8]) -> Option<Color> {
    let mut w = [0f32; 36];
    let mut sum = [(0f32, 0f32, 0f32); 36];
    let mut n = 0f32;
    for p in rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 128) {
        let c = Color { r: p[0] as f32 / 255.0, g: p[1] as f32 / 255.0, b: p[2] as f32 / 255.0, a: 1.0 };
        let (h, s, l) = c.hsl();
        n += 1.0;
        let k = s * (1.0 - (2.0 * l - 1.0).abs()).powf(0.7);
        if k < 0.06 {
            continue;
        }
        let i = (h / 10.0) as usize % 36;
        w[i] += k;
        sum[i].0 += c.r * k;
        sum[i].1 += c.g * k;
        sum[i].2 += c.b * k;
    }
    let smooth = |i: usize| w[i] + 0.6 * (w[(i + 1) % 36] + w[(i + 35) % 36]);
    let i = (0..36).max_by(|&a, &b| smooth(a).total_cmp(&smooth(b)))?;
    if w[i] < n * 0.004 || w[i] == 0.0 {
        return None;
    }
    let c = Color { r: sum[i].0 / w[i], g: sum[i].1 / w[i], b: sum[i].2 / w[i], a: 1.0 };
    Some(vivid(c))
}

/// Same hue, in the range where it works as an accent on dark and light glass.
pub fn vivid(c: Color) -> Color {
    let (h, s, l) = c.hsl();
    readable(Color::from_hsl(h, s.clamp(0.55, 0.85), l.clamp(0.58, 0.68)))
}
/// Same colour, only lighter where it would be lost on dark glass. A grey one stays grey.
pub fn readable(mut out: Color) -> Color {
    // Blues and violets look darker than their lightness says.
    for _ in 0..8 {
        if out.contrast(rgb(0x131318)) >= 5.0 {
            break;
        }
        out = out.mix(Color::WHITE, 0.08);
    }
    out
}

/// How much a letter's halo covers of what is right next to the letter, at most.
pub const HALO: f32 = 0.45;
const NONE: Color = Color::BLACK.alpha(0.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// Light glass on something that is nearly white itself.
    pub pale: bool,
    pub text: Color,
    pub dim: Color,
    pub faint: Color,
    pub card: Color,
    /// Buttons and the empty part of sliders, rings and switches.
    pub track: Color,
    /// What fields and pickers sit in, and what lies on top there: the chosen item.
    pub well: Color,
    pub raised: Color,
    /// Under the pointer.
    pub glow: Color,
    pub line: Color,
    pub accent: Color,
    pub on_accent: Color,
    /// Glass tint, top and bottom.
    pub tint: (Color, Color),
    /// The opaque fallback when Windows' transparency effects are off.
    pub solid: Color,
    /// Light on the edge: where it falls, and what is left of it on the sides turned away.
    pub rim: Color,
    pub edge: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    /// The soft shade around letters, in the colour of the place. Its alpha says how strong it is, 0 for none.
    pub halo: Color,
    /// How its edge is cut.
    pub cut: Cut,
}

/// The rounded inner edge of the glass, from the rim inwards: distance from the outside, width,
/// and how much of the rim's light it catches.
pub const BEVEL: [(f32, f32, f32); 3] = [(1.0, 1.5, 0.30), (2.5, 2.0, 0.16), (4.5, 2.5, 0.07)];

impl Palette {
    /// Light from the upper left that leaves again at the lower right, as stops of a diagonal gradient.
    /// `k` is its strength.
    pub fn light(&self, k: f32) -> [(f32, Color); 5] {
        let at = |c: Color, a: f32| c.alpha(c.a * a * k);
        if self.pale {
            // Light cannot be seen on white, so the rim is drawn by what it leaves dark.
            return [0.0, 0.3, 0.5, 0.72, 1.0].map(|p| (p, at(self.edge, 0.55 + 0.45 * p)));
        }
        [(0.0, at(self.rim, 1.0)), (0.3, at(self.rim, 0.34)), (0.5, at(self.edge, 1.0)), (0.72, at(self.rim, 0.2)), (1.0, at(self.rim, 0.72))]
    }
    /// The body of the glass from top to bottom, with a sheen where it faces the light.
    pub fn body(&self) -> [(f32, Color); 3] {
        let (top, bottom) = self.tint;
        [(0.0, top.mix(Color::WHITE.alpha(top.a), 0.05)), (0.35, top), (1.0, bottom)]
    }
    /// The colour the glass itself has at `t` of the way down.
    pub fn body_at(&self, t: f32) -> Color {
        let stops = self.body();
        let i = if t < stops[1].0 { 0 } else { 1 };
        let ((from, a), (to, b)) = (stops[i], stops[i + 1]);
        a.mix(b, ((t - from) / (to - from)).clamp(0.0, 1.0))
    }
    /// A colour of what is behind as the glass shows it. Nearly all of them stay as they are. Only what comes close to the
    /// colour of the text is held back a little, all three parts alike, so that no hue turns grey: white more than a hue as strong,
    /// for letters are lost on it first.
    pub fn through(&self, c: [f32; 3]) -> [f32; 3] {
        // Dark letters need more help on a dark desktop than light ones on a bright one.
        let (peak, mean) = if self.dark { ((0.55, 0.3), (0.50, 0.15)) } else { ((0.45, 0.35), (0.42, 0.22)) };
        let far = |v: f32| if self.dark { v } else { 1.0 - v };
        let c = c.map(far);
        let held = |v: f32, (from, rest): (f32, f32)| if v > from { (from + (v - from) * rest) / v } else { 1.0 };
        let k = held(c[0].max(c[1]).max(c[2]), peak).min(held((c[0] + c[1] + c[2]) / 3.0, mean));
        c.map(|v| far((v * k).clamp(0.0, 1.0)))
    }
    /// Whether glass over something of this brightness (luminance, 0–1) is better dark, with light letters. `dark` is what the
    /// user chose; it decides in between. `was` is what the glass is now, so that it does not keep changing its mind.
    pub fn suits_dark(light: f32, dark: bool, was: bool) -> bool {
        let (down, up) = if dark { (0.26, 0.34) } else { (0.14, 0.20) };
        light < if was { up } else { down }
    }
    /// The same where some of it is dark: `murk` is how much, 0–1. There light glass is a grey slab with dark letters on it, however
    /// bright the rest may be.
    pub fn suits_light(murk: f32, dark: bool, was_dark: bool) -> bool {
        let (up, down) = if dark { (0.10, 0.20) } else { (0.35, 0.50) };
        murk < if was_dark { up } else { down }
    }
    /// The same for a place where the glass shows `mean` on the whole and `worst` where letters are hardest to read. Only
    /// as much shade goes around the letters as they need there, and mostly that is none.
    pub fn over(mut self, mean: Color, worst: Color) -> Palette {
        let ground = mean.mix(if self.dark { Color::BLACK } else { Color::WHITE }, 0.75);
        let need = (0..9).map(|i| i as f32 * HALO / 9.0).find(|a| self.text.contrast(worst.mix(ground, *a)) >= 4.5).unwrap_or(HALO);
        self.halo = ground.alpha(if need < 0.06 { 0.0 } else { need });
        // What is written faintly is lost there first.
        let (t, full) = (self.halo.a / HALO, if self.dark { (0.96, 0.88) } else { (0.90, 0.80) });
        self.dim.a += (full.0 - self.dim.a) * t;
        self.faint.a += (full.1 - self.faint.a) * t;
        if !self.dark && mean.luminance() > 0.6 {
            // White on white would not be seen: here the parts of the glass are set off by a trace of shade instead.
            self.card = Color::BLACK.alpha(0.04);
            self.edge = Color::BLACK.alpha(0.16);
            self.pale = true;
        }
        self
    }
    /// Whether changing from one to the other is worth painting everything again.
    pub fn unlike(&self, o: &Palette) -> bool {
        self.dark != o.dark || self.pale != o.pale || (self.halo.a - o.halo.a).abs() > 0.12
    }
    /// On the way to other colours for glass that stays as light or dark as it is: only the shade around the letters and the
    /// faint letters differ then. `step` is how much of the shade may come or go at once.
    pub fn toward(&self, to: &Palette, step: f32) -> Palette {
        let far = (to.halo.a - self.halo.a).abs();
        if self.dark != to.dark || far <= step {
            return *to;
        }
        let mix = |a: f32, b: f32| a + (b - a) * step / far;
        let mut p = *to;
        p.halo.a = mix(self.halo.a, to.halo.a);
        p.dim.a = mix(self.dim.a, to.dim.a);
        p.faint.a = mix(self.faint.a, to.faint.a);
        p
    }
    /// `shade`: how much of its own colour the glass has, from none at all to nearly painted over.
    pub fn new(dark: bool, accent: Color, shade: f32) -> Self {
        let (h, _, _) = accent.hsl();
        let shade = shade.clamp(0.0, 1.0);
        let on_accent = if accent.contrast(rgb(0x101014)) >= accent.contrast(Color::WHITE) { rgb(0x101014) } else { Color::WHITE };
        if dark {
            let base = Color::from_hsl(h, 0.16, 0.075);
            let deep = Color::from_hsl(h, 0.20, 0.055);
            Self {
                dark,
                pale: false,
                text: rgb(0xf6f6f8),
                dim: Color::WHITE.alpha(0.84),
                faint: Color::WHITE.alpha(0.64),
                card: Color::WHITE.alpha(0.065),
                track: Color::WHITE.alpha(0.12),
                well: Color::WHITE.alpha(0.065),
                raised: Color::WHITE.alpha(0.17),
                glow: Color::WHITE.alpha(0.065),
                line: Color::WHITE.alpha(0.09),
                accent,
                on_accent,
                tint: (base.alpha(0.88 * shade), deep.alpha(0.92 * shade)),
                solid: Color::from_hsl(h, 0.10, 0.09),
                rim: Color::WHITE.alpha(0.30),
                edge: Color::WHITE.alpha(0.05),
                good: rgb(0x4ade80),
                warn: rgb(0xfbbf24),
                bad: rgb(0xf87171),
                halo: NONE,
                cut: Cut::USUAL,
            }
        } else {
            let base = Color::from_hsl(h, 0.30, 0.97);
            let mut accent = accent;
            while accent.contrast(Color::WHITE) < 4.5 {
                accent = accent.mix(Color::BLACK, 0.06);
            }
            Self {
                dark,
                pale: false,
                text: rgb(0x16161a),
                dim: Color::BLACK.alpha(0.72),
                faint: Color::BLACK.alpha(0.56),
                card: Color::WHITE.alpha(0.30),
                track: Color::BLACK.alpha(0.08),
                well: Color::BLACK.alpha(0.055),
                raised: Color::WHITE.alpha(0.88),
                glow: Color::BLACK.alpha(0.045),
                line: Color::BLACK.alpha(0.08),
                accent,
                on_accent: Color::WHITE,
                tint: (base.alpha(0.88 * shade), base.mix(Color::from_hsl(h, 0.35, 0.9), 0.6).alpha(0.92 * shade)),
                solid: Color::from_hsl(h, 0.16, 0.95),
                rim: Color::WHITE.alpha(0.55),
                edge: Color::BLACK.alpha(0.04),
                good: rgb(0x16a34a),
                warn: rgb(0xb45309),
                bad: rgb(0xdc2626),
                halo: NONE,
                cut: Cut::USUAL,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hsl_round_trip() {
        for c in [0x336699, 0xffcc00, 0x10ff80, 0x7f7f7f, 0xd76689] {
            let (h, s, l) = rgb(c).hsl();
            assert_eq!(Color::from_hsl(h, s, l).hex(), rgb(c).hex());
        }
    }
    #[test]
    fn a_dull_colour_becomes_readable_and_keeps_its_hue() {
        let c = readable(rgb(0x7b797d));
        assert!(c.contrast(rgb(0x131318)) >= 5.0);
        assert!(c.hsl().1 < 0.1, "grey stays grey");
        assert_eq!(readable(Color::WHITE), Color::WHITE);
    }
    #[test]
    fn accent_follows_the_image() {
        let img = |hex: u32, n: usize| [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255].repeat(n);
        let mut px = img(0x808080, 600);
        px.extend(img(0xd05070, 300));
        px.extend(img(0x3060c0, 100));
        let (h, ..) = accent(&px).unwrap().hsl();
        assert!(!(20.0..=330.0).contains(&h), "{h}");
        assert_eq!(accent(&img(0x404040, 100)), None);
        assert_eq!(accent(&[]), None);
    }
    /// Next to the letters there is also their halo, which the painter puts there.
    #[test]
    fn text_is_readable_on_glass_over_anything() {
        for h in (0..360).step_by(15) {
            for (dark, worst) in [(true, Color::WHITE), (false, Color::BLACK)] {
                let p = Palette::new(dark, vivid(Color::from_hsl(h as f32, 0.9, 0.4)), 0.0);
                let [r, g, b] = p.through([worst.r; 3]);
                let behind = Color { r, g, b, a: 1.0 };
                for (_, t) in p.body() {
                    let seen = behind.mix(t.alpha(1.0), t.a);
                    let seen = seen.mix(if dark { Color::BLACK } else { Color::WHITE }, HALO);
                    assert!(p.text.contrast(seen) >= 4.5, "hue {h} dark {dark}: {}", p.text.contrast(seen));
                }
            }
        }
    }
    #[test]
    fn shade_comes_in_steps_that_nobody_sees() {
        let p = Palette::new(true, rgb(0x7aa2f7), 0.0);
        let to = p.over(Color::WHITE, Color::WHITE);
        assert!(to.dim.a > p.dim.a + 0.1 && to.faint.a > p.faint.a + 0.2, "faint letters are helped, too");
        let (mut at, mut steps) = (p, 0);
        while at != to {
            let next = at.toward(&to, 0.07);
            assert!((next.halo.a - at.halo.a).abs() < 0.0701 && next.faint.a > at.faint.a && next.dim.a > at.dim.a);
            (at, steps) = (next, steps + 1);
        }
        assert_eq!(steps, 7);
    }
    #[test]
    fn letters_get_no_more_shade_than_they_need() {
        let (light, dark) = (Palette::new(false, rgb(0x7aa2f7), 0.0), Palette::new(true, rgb(0x7aa2f7), 0.0));
        let grey = |v: f32| Color { r: v, g: v, b: v, a: 1.0 };
        assert_eq!(light.over(Color::WHITE, Color::WHITE).halo.a, 0.0);
        assert!(light.over(Color::WHITE, Color::WHITE).pale);
        assert_eq!(dark.over(grey(0.2), grey(0.4)).halo.a, 0.0);
        let mixed = dark.over(grey(0.3), grey(0.7));
        assert!(mixed.halo.a > 0.2 && mixed.halo.luminance() < 0.05);
    }
    #[test]
    fn glass_turns_light_over_white_and_dark_over_black_whatever_the_theme() {
        for theme in [true, false] {
            for was in [true, false] {
                assert!(!Palette::suits_dark(0.9, theme, was));
                assert!(Palette::suits_dark(0.03, theme, was));
            }
            // In between it stays what it is.
            let mid = if theme { 0.3 } else { 0.17 };
            assert!(Palette::suits_dark(mid, theme, true) && !Palette::suits_dark(mid, theme, false));
        }
    }
    #[test]
    fn the_glass_has_no_colour_of_its_own() {
        for dark in [true, false] {
            let p = Palette::new(dark, rgb(0x7aa2f7), 0.0);
            assert_eq!((p.tint.0.a, p.tint.1.a), (0.0, 0.0));
            let plain = if dark { [0.5, 0.48, 0.46] } else { [0.6, 0.58, 0.56] };
            assert!(p.through(plain).iter().zip(plain).all(|(a, b)| (a - b).abs() < 1e-6));
            // What is held back keeps its hue.
            let (from, to) = (Color { r: 1.0, g: 0.8, b: 0.2, a: 1.0 }, p.through([1.0, 0.8, 0.2]));
            let to = Color { r: to[0], g: to[1], b: to[2], a: 1.0 };
            assert!((from.hsl().0 - to.hsl().0).abs() < 1.0);
            assert!(Palette::new(dark, rgb(0x7aa2f7), 1.0).tint.0.a > 0.8);
        }
    }
    #[test]
    fn text_is_readable_on_every_accent() {
        for h in (0..360).step_by(15) {
            for dark in [true, false] {
                let p = Palette::new(dark, vivid(Color::from_hsl(h as f32, 0.9, 0.4)), 0.7);
                assert!(p.text.contrast(p.solid) > 7.0);
                assert!(p.on_accent.contrast(p.accent) > 3.0, "hue {h} dark {dark}: {}", p.on_accent.contrast(p.accent));
            }
        }
    }
}
