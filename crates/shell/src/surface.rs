//! A piece of glass together with what is in it. Painting happens only here; everything that
//! moves is handed to the compositor.
use crate::state::{Field, State, What};
use crate::ui::{bar_of, draw_sprite, paint_bead, Bead, Ctx, Drawn, Hold, Out, Part, Spot, Sprite, Ui, SWITCH_GAP};
use crate::views;
use smooth_compose::glass::{fade, go, scale, zoom};
use smooth_compose::parts::{self, glide, soft_edges, Build, Caret, Frame, Lens, Marquee, Skin, Wave};
use smooth_compose::play;
use smooth_compose::{Gfx, Glass, GlassStyle, Layer, Shape};
use smooth_core::color::{Color, Palette};
use smooth_core::config::Edge;
use smooth_core::optics;
use smooth_core::{rect, Rect};
use smooth_motion::{Motion, Spring};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

/// What painting needs to know.
#[derive(Clone, Copy)]
pub struct Cx<'a> {
    pub gfx: &'a Rc<Gfx>,
    pub st: &'a State,
    /// The colours of the glass that is painted.
    pub pal: Palette,
    pub motion: Motion,
    pub ctx: Ctx,
    pub scale: f32,
    pub lens: &'a Lens,
}
impl Cx<'_> {
    pub fn on(&self, pal: Palette) -> Self {
        Cx { pal, ..*self }
    }
}

/// How much shade around the letters may come or go at once, and how long until the next bit.
const INK: f32 = 0.07;
const INK_STEP: Duration = Duration::from_millis(33);
const TILE: f32 = 480.0;
/// Where strip `i` begins and how high it is. It ends on a whole pixel, or two strips would share one,
/// and what is translucent would show a line there.
fn strip(i: i32, total: f32, k: f32) -> (f32, f32) {
    let tile = tile(k);
    let y = i as f32 * tile;
    // A hair less than whole pixels, as layers round up.
    (y, (tile - 0.01 / k).min(total - y).max(1.0))
}
fn tile(k: f32) -> f32 {
    (TILE * k).round() / k
}
/// How much an icon grows right under the pointer.
const GROWTH: f32 = 1.4;

pub fn px(r: Rect, k: f32) -> Rect {
    let (x, y) = ((r.x * k).round(), (r.y * k).round());
    rect(x, y, (r.right() * k).round() - x, (r.bottom() * k).round() - y)
}

/// One of the clickable places of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Chrome(usize),
    Body(usize),
}

/// A bead the compositor moves, and what it was made from.
struct Grip {
    key: (Hold, String),
    of: Bead,
    pal: Palette,
    bead: parts::Bead,
    host: ContainerVisual,
    /// They are only looked at by the brushes, but have to be there.
    layers: Vec<Layer>,
}
/// Room for the shadow around a resting bead.
const SHADE: f32 = 4.0;

impl Grip {
    fn build(b: &Bead, k: f32) -> Build {
        let (r, at) = (px(b.r, k), b.at.scale(k));
        let (radius, grow) = match b.hold {
            Hold::Slide => (at.h / 2.0, (0.36, 0.55)),
            Hold::Switch => (at.h / 2.0, (0.45, 0.62)),
            Hold::Choice => (b.q * k, ((14.0 * k / at.w).min(0.12), 0.26)),
        };
        let end = SWITCH_GAP * k + at.w / 2.0;
        let switch = (b.hold == Hold::Switch).then_some((end, r.w - end));
        Build { area: (r.w, r.h), size: (at.w, at.h), radius, grow, switch, margin: if b.hold == Hold::Choice { 0.0 } else { SHADE * k } }
    }
    fn new(cx: &Cx, host: &ContainerVisual, key: (Hold, String), b: &Bead) -> Result<Grip> {
        let (k, pal) = (cx.scale, &cx.pal);
        let build = Self::build(b, k);
        let mut layers = vec![cx.gfx.layer()?, cx.gfx.layer()?, cx.gfx.layer()?, cx.gfx.layer()?];
        Self::ink(cx, &layers, b)?;
        layers[3].stretch()?;
        let (w, h) = build.at(1.0, 0.0);
        let (w, h) = (w.round(), h.round());
        let (_, done, left) = bar_of(pal, b);
        let bar = (b.hold == Hold::Slide).then_some(optics::Bar { thick: b.q * k, done, left });
        let picture = optics::bead(w, h, bar, pal.dark);
        let glass = cx.gfx.layer()?;
        glass.paint(w, h, 1.0, |p| p.raw(w as u32, h as u32, &picture))?;
        glass.stretch()?;
        layers.push(glass);
        let choice = b.hold == Hold::Choice;
        let skin = Skin { before: layers[0].brush(), after: layers[if choice { 0 } else { 1 }].brush(), inside: choice.then(|| layers[2].brush()), rest: layers[3].brush(), glass: layers[4].brush() };
        let bead = parts::Bead::new(cx.gfx, build, &skin, Self::x(b, k))?;
        host.Children()?.InsertAtTop(&bead.visual)?;
        Ok(Grip { key, of: b.clone(), pal: *pal, bead, host: host.clone(), layers })
    }
    /// All that has the colours of the page in it.
    fn ink(cx: &Cx, layers: &[Layer], b: &Bead) -> Result<()> {
        let (k, pal) = (cx.scale, &cx.pal);
        for (l, part) in layers.iter().zip([Part::Before, Part::After, Part::Inside]) {
            l.paint(b.r.w, b.r.h, k, |p| p.inner(rect(-b.r.x, -b.r.y, b.r.right(), b.r.bottom()), |p| paint_bead(p, pal, b, part)))?;
        }
        let m = Self::build(b, k).margin / k;
        layers[3].paint(b.at.w + m * 2.0, b.at.h + m * 2.0, k, |p| p.inner(rect(m - b.at.x, m - b.at.y, b.at.right() + m, b.at.bottom() + m), |p| paint_bead(p, pal, b, Part::Rest)))
    }
    /// Where the middle of the bead belongs, in pixels of the control.
    fn x(b: &Bead, k: f32) -> f32 {
        (b.at.cx() - b.r.x) * k
    }
    fn drop_out(&self) {
        let _ = self.host.Children().and_then(|c| c.Remove(&self.bead.visual));
    }
    /// Does it only have to move to become this one?
    fn fits(&self, cx: &Cx, host: &ContainerVisual, b: &Bead) -> bool {
        // How strongly the glass is tinted is nothing to a bead.
        let pal = |p: &Palette| (p.dark, p.accent, p.track, p.text, p.raised);
        self.host == *host && pal(&self.pal) == pal(&cx.pal) && self.of.labels == b.labels && self.of.q == b.q && Self::build(b, cx.scale) == self.bead.build && !self.layers.iter().any(|l| l.stale())
    }
    fn go(&self, cx: &Cx, x: f32) -> Result<()> {
        // Held, it stays under the pointer.
        let on = if self.bead.held() { cx.motion.feedback().map(|s| Spring::new(s.omega * 2.5, 1.0)) } else { cx.motion.follow() };
        self.bead.go(x, on, cx.motion.drop(true))
    }
}
/// Match the beads on screen with the ones that are painted now. One that is still there keeps moving as it does. Returns those of
/// another page: they are seen until that is gone.
fn grips(cx: &Cx, host: &ContainerVisual, all: &mut Vec<Grip>, out: &Out) -> Result<Vec<Grip>> {
    let mut left = vec![];
    let mut old = std::mem::take(all);
    for b in out.beads.iter().filter(|_| cx.gfx.shared.beads.get()) {
        let mut name = out.spots.get(b.spot).map(|s| format!("{}{}", s.detail, s.label)).unwrap_or_default();
        while all.iter().any(|g| g.key == (b.hold, name.clone())) {
            name.push('+');
        }
        let key = (b.hold, name);
        let was = old.iter().position(|g| g.key == key).map(|i| old.remove(i));
        let mut g = match was {
            Some(mut g) if g.fits(cx, host, b) => {
                if g.pal != cx.pal {
                    // It stays where it is, and in the hand that holds it.
                    Grip::ink(cx, &g.layers, b)?;
                    g.layers[3].stretch()?;
                    g.pal = cx.pal;
                }
                g
            }
            was => {
                let g = Grip::new(cx, host, key, b)?;
                if let Some(old) = was {
                    // Of another size it would come from the wrong place.
                    if old.bead.build.area == g.bead.build.area {
                        g.bead.resume(&old.bead, cx.motion.follow())?;
                    }
                    if old.host == *host {
                        old.drop_out();
                    } else {
                        left.push(old);
                    }
                }
                g
            }
        };
        let at = px(b.r, cx.scale);
        g.bead.visual.SetOffset(Vector3 { X: at.x, Y: at.y, Z: 0.0 })?;
        // One that is held goes by the pointer alone, which may be further on than what is painted.
        if !g.bead.held() {
            g.go(cx, Grip::x(b, cx.scale))?;
        }
        g.of = b.clone();
        all.push(g);
    }
    let (gone, others): (Vec<_>, Vec<_>) = old.into_iter().partition(|g| g.host == *host);
    gone.iter().for_each(Grip::drop_out);
    left.extend(others);
    Ok(left)
}
/// See whether the compositor understands how beads move, before anything relies on it. If not, they are painted instead.
pub fn try_beads(gfx: &Rc<Gfx>) {
    let tried = || -> Result<()> {
        let l = [gfx.layer()?, gfx.layer()?];
        for l in &l {
            l.paint(8.0, 8.0, 1.0, |_| {})?;
        }
        let build = Build { area: (80.0, 30.0), size: (30.0, 20.0), radius: 10.0, grow: (0.3, 0.5), switch: None, margin: 4.0 };
        let b = l[0].brush();
        let bead = parts::Bead::new(gfx, build, &Skin { before: b, after: b, inside: Some(b), rest: b, glass: l[1].brush() }, 20.0)?;
        bead.go(40.0, Some(Spring::new(20.0, 1.0)), Some(Spring::new(20.0, 0.5)))?;
        bead.soften(&gfx.compositor.CreateContainerVisual()?.cast()?, 0.0, 100.0, 20.0)
    };
    gfx.shared.beads.set(tried().is_ok());
}

/// The scrolled part. It is painted in strips, and only the ones near the view exist.
struct Body {
    clip: ContainerVisual,
    scroller: ContainerVisual,
    strips: BTreeMap<i32, Layer>,
    hover: Frame,
    ring: Option<Frame>,
    focus: Option<Frame>,
    caret: Option<Caret>,
    grips: Vec<Grip>,
    thumb: SpriteVisual,
    area: Rect,
    total: f32,
    scroll: f32,
    out: Out,
}

impl Body {
    fn new(cx: &Cx, host: &ContainerVisual, area: Rect, total: f32) -> Result<Body> {
        let c = &cx.gfx.compositor;
        let k = cx.scale;
        let a = px(area, k);
        let clip = c.CreateContainerVisual()?;
        clip.SetOffset(Vector3 { X: a.x, Y: a.y, Z: 0.0 })?;
        clip.SetSize(Vector2 { X: a.w, Y: a.h })?;
        clip.SetClip(&c.CreateInsetClip()?)?;
        let scroller = c.CreateContainerVisual()?;
        clip.Children()?.InsertAtTop(&scroller)?;
        let hover = Frame::new(cx.gfx, (a.w, total * k), 0.0, cx.pal.glow)?;
        scroller.Children()?.InsertAtTop(&hover.visual)?;
        let thumb = c.CreateSpriteVisual()?;
        thumb.SetBrush(&c.CreateColorBrushWithColor(smooth_compose::glass::ui_color(cx.pal.faint))?)?;
        thumb.SetOpacity(0.0)?;
        clip.Children()?.InsertAtTop(&thumb)?;
        host.Children()?.InsertAtTop(&clip)?;
        Ok(Body { clip, scroller, strips: BTreeMap::new(), hover, ring: None, focus: None, caret: None, grips: vec![], thumb, area, total, scroll: 0.0, out: Out::default() })
    }
    fn paint(&mut self, cx: &Cx, w: &What, again: bool) -> Result<()> {
        let k = cx.scale;
        let tile = tile(k);
        let last = ((self.total / tile).ceil() as i32 - 1).max(0);
        let from = (((self.scroll - tile * 0.5) / tile).floor() as i32).clamp(0, last);
        let to = (((self.scroll + self.area.h + tile * 0.5) / tile).floor() as i32).clamp(0, last);
        let kids = self.scroller.Children()?;
        self.strips.retain(|i, l| {
            let keep = (from - !again as i32..=to + !again as i32).contains(i);
            if !keep {
                let _ = kids.Remove(&l.visual);
            }
            keep
        });
        for i in from..=to {
            if self.strips.contains_key(&i) && !again {
                continue;
            }
            let (y, h) = strip(i, self.total, k);
            let fresh = !self.strips.contains_key(&i);
            if fresh {
                self.strips.insert(i, cx.gfx.layer()?);
            }
            let l = &self.strips[&i];
            let out = &mut self.out;
            l.paint(self.area.w, h, k, |p| {
                p.inner(rect(0.0, -y, self.area.w, self.total), |p| {
                    let mut ui = Ui::on(p, cx.st, cx.ctx, cx.pal);
                    views::body(&mut ui, w);
                    *out = ui.out;
                })
            })?;
            if fresh {
                let top = (y * k).round();
                l.visual.SetOffset(Vector3 { X: 0.0, Y: top, Z: 0.0 })?;
                if self.limit() > 0.0 {
                    soft_edges(cx.gfx, l, &self.scroller.cast()?, top, self.area.h * k, self.total * k, 26.0 * k)?;
                }
                kids.InsertAtBottom(&l.visual)?;
            }
        }
        grips(cx, &self.scroller, &mut self.grips, &self.out)?;
        if self.limit() > 0.0 {
            for g in &self.grips {
                g.bead.soften(&self.scroller.cast()?, px(g.of.r, k).y, self.area.h * k, 26.0 * k)?;
            }
        }
        match self.out.ring {
            Some((r, q)) => {
                if self.ring.is_none() {
                    let f = Frame::new(cx.gfx, (self.area.w * k, self.total * k), (2.0 * k).round(), cx.pal.accent)?;
                    kids.InsertAtTop(&f.visual)?;
                    self.ring = Some(f);
                }
                self.ring.as_ref().unwrap().go(px(r, k), q * k, cx.motion.follow(), Duration::ZERO)?;
            }
            None => {
                if let Some(f) = self.ring.take() {
                    kids.Remove(&f.visual)?;
                }
            }
        }
        match (self.out.caret, &self.caret) {
            (Some(r), Some(c)) => c.place(px(r, k))?,
            (Some(r), None) => {
                let c = Caret::new(cx.gfx, cx.pal.accent)?;
                kids.InsertAtTop(&c.visual)?;
                c.place(px(r, k))?;
                self.caret = Some(c);
            }
            (None, _) => {
                if let Some(c) = self.caret.take() {
                    kids.Remove(&c.visual)?;
                }
            }
        }
        Ok(())
    }
    /// Scroll no further than it takes to see all of `r`.
    fn show(&mut self, cx: &Cx, w: &What, r: Rect) -> Result<()> {
        let spring = cx.motion.follow().map(|s| Spring::new(s.omega, 1.0));
        // Clear of the edges, where everything fades. At the top the heading above it comes along.
        const EDGE: f32 = 24.0;
        if r.y < 60.0 {
            self.go(cx, w, 0.0, spring)
        } else if r.y - EDGE < self.scroll {
            self.go(cx, w, r.y - EDGE, spring)
        } else if r.bottom() + EDGE > self.scroll + self.area.h {
            self.go(cx, w, r.bottom() + EDGE - self.area.h, spring)
        } else {
            Ok(())
        }
    }
    fn limit(&self) -> f32 {
        (self.total - self.area.h).max(0.0)
    }
    /// Put the mark on the right edge where the scrolling has got to.
    fn mark(&self, k: f32, spring: Option<Spring>) -> Result<()> {
        let h = (self.area.h * self.area.h / self.total.max(1.0)).max(24.0);
        let y = (self.area.h - h) * self.scroll / self.limit().max(1.0);
        self.thumb.SetSize(Vector2 { X: (3.0 * k).round(), Y: h * k })?;
        glide(&self.thumb, ((self.area.w - 4.0) * k).round(), y * k, spring)
    }
    fn go(&mut self, cx: &Cx, w: &What, to: f32, spring: Option<Spring>) -> Result<()> {
        let to = to.clamp(0.0, self.limit());
        if to == self.scroll {
            return Ok(());
        }
        self.scroll = to;
        self.paint(cx, w, false)?;
        glide(&self.scroller, 0.0, -(to * cx.scale).round(), spring)?;
        // Show for a moment where we are.
        self.mark(cx.scale, spring)?;
        let a = cx.gfx.compositor.CreateScalarKeyFrameAnimation()?;
        for (t, v) in [(0.1, 1.0), (0.6, 1.0), (1.0, 0.0)] {
            a.InsertKeyFrame(t, v)?;
        }
        a.SetDuration(smooth_compose::glass::span(Duration::from_millis(900)))?;
        self.thumb.StartAnimation(h!("Opacity"), &a)
    }
    /// Begin where the page before this one had got to.
    fn resume(&mut self, cx: &Cx, w: &What, at: f32) -> Result<()> {
        self.scroll = at.clamp(0.0, self.limit());
        self.paint(cx, w, false)?;
        glide(&self.scroller, 0.0, -(self.scroll * cx.scale).round(), None)?;
        self.mark(cx.scale, None)
    }
}

/// A sprite on screen. A picture has two parts: the outer one glides to its place and grows under
/// the pointer, the picture inside gives way and hops.
struct Live {
    sprite: Sprite,
    pic: Option<(ContainerVisual, Layer)>,
    dot: Option<Frame>,
}

/// What can happen to a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Poke {
    Down,
    Up,
    /// So many units high.
    Hop(f32),
    Dip,
}
/// How far a hop goes when something opens, and when it only comes to the front.
pub const LEAP: f32 = 15.0;
pub const STEP: f32 = 6.0;

/// One content of the glass. Another panel is a new page fading in; another list under the
/// same chrome keeps this page and cross-fades only the list.
pub struct Page {
    root: ContainerVisual,
    above: ContainerVisual,
    chrome: Layer,
    size: Rect,
    body: Option<Body>,
    hover: Option<Frame>,
    ring: Option<Frame>,
    focus: Option<Frame>,
    caret: Option<Caret>,
    grips: Vec<Grip>,
    wave: Option<(Rect, Color, Wave)>,
    marquee: Option<(Rect, String, Marquee)>,
    sprites: HashMap<String, Live>,
    /// On their way out: from where to take them, and when.
    gone: Vec<(ContainerVisual, Visual, Instant)>,
    turned: bool,
    /// The colours it was painted with last.
    ink: Option<Palette>,
    /// Beads of the page before this one.
    left: Vec<Grip>,
    /// Follows the pointer, so it is not told where to be.
    pub held: Option<String>,
    pub out: Out,
}

impl Page {
    fn new(cx: &Cx, glass: &Glass) -> Result<Page> {
        let c = &cx.gfx.compositor;
        let (root, above) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?);
        let chrome = cx.gfx.layer()?;
        root.Children()?.InsertAtTop(&chrome.visual)?;
        glass.content.Children()?.InsertAtTop(&root)?;
        glass.above.Children()?.InsertAtTop(&above)?;
        Ok(Page {
            root,
            above,
            chrome,
            size: Rect::default(),
            body: None,
            hover: None,
            ring: None,
            focus: None,
            caret: None,
            grips: vec![],
            wave: None,
            marquee: None,
            sprites: HashMap::new(),
            gone: vec![],
            turned: false,
            ink: None,
            left: vec![],
            held: None,
            out: Out::default(),
        })
    }

    fn drop_part(&self, v: &impl Interface) {
        if let Ok(v) = v.cast::<Visual>() {
            let _ = self.root.Children().and_then(|c| c.Remove(&v));
        }
    }

    /// The list that was there fades out under the new one, then goes.
    fn retire(&mut self, cx: &Cx, old: Body) -> Result<()> {
        let out = cx.motion.content_out();
        fade(&old.clip, None, 0.0, out, Duration::ZERO)?;
        self.gone.push((self.root.clone(), old.clip.cast()?, Instant::now() + out));
        Ok(())
    }

    /// `at`: the glass' target in units of the interface. `swap`: another list under the same
    /// chrome, so the list cross-fades and starts at its top, however alike the two lists are.
    fn paint(&mut self, cx: &Cx, glass: &Glass, w: &What, at: Rect, swap: bool) -> Result<()> {
        let k = cx.scale;
        let p = px(at, k);
        if (p.w, p.h) != (self.size.w, self.size.h) {
            self.size = p;
            glass.pin(&self.root.cast()?, p.w, p.h)?;
            glass.pin(&self.above.cast()?, p.w, p.h)?;
            // These are as large as the page.
            for f in [self.hover.take(), self.ring.take(), self.focus.take()].into_iter().flatten() {
                self.drop_part(&f.visual);
            }
        }
        let mut out = Out::default();
        self.chrome.paint(at.w, at.h, k, |p| {
            let mut ui = Ui::on(p, cx.st, cx.ctx, cx.pal);
            views::draw(&mut ui, w);
            out = ui.out;
        })?;
        self.out = out;
        self.left = grips(cx, &self.root, &mut self.grips, &self.out)?;
        let other = self.ink.replace(cx.pal).is_some_and(|p| p != cx.pal);
        self.parts(cx, other)?;
        self.sprites(cx, other)?;
        match self.out.body {
            Some((area, total)) => {
                if swap || self.body.as_ref().is_none_or(|b| b.area != area || b.total != total) {
                    let was = self.body.take();
                    let mut b = Body::new(cx, &self.root, area, total)?;
                    if swap {
                        b.scroll = 0.0;
                        fade(&b.clip, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                        if let Some(old) = was {
                            self.retire(cx, old)?;
                        }
                    } else if let Some(old) = was {
                        self.drop_part(&old.clip);
                        b.scroll = old.scroll.clamp(0.0, b.limit());
                        b.grips = old.grips;
                        glide(&b.scroller, 0.0, -(b.scroll * k).round(), None)?;
                    }
                    // It must be in its place before it is seen for the first time.
                    b.mark(k, None)?;
                    self.body = Some(b);
                }
                self.body.as_mut().unwrap().paint(cx, w, true)?;
            }
            None => {
                if let Some(b) = self.body.take() {
                    if swap {
                        self.retire(cx, b)?;
                    } else {
                        self.drop_part(&b.clip);
                    }
                }
            }
        }
        if swap {
            // Places have new numbers: no frame may stay on the place it had.
            self.hover(cx, None)?;
            self.focus(cx, w, None)?;
        }
        Ok(())
    }

    fn parts(&mut self, cx: &Cx, other: bool) -> Result<()> {
        let (k, pal, kids) = (cx.scale, &cx.pal, self.root.Children()?);
        let area = (self.size.w, self.size.h);
        match self.out.ring {
            Some((r, q)) => {
                if self.ring.is_none() {
                    let f = Frame::new(cx.gfx, area, (2.0 * k).round(), pal.accent)?;
                    kids.InsertAtTop(&f.visual)?;
                    self.ring = Some(f);
                }
                self.ring.as_ref().unwrap().go(px(r, k), q * k, cx.motion.follow(), Duration::ZERO)?;
            }
            None => {
                if let Some(f) = self.ring.take() {
                    self.drop_part(&f.visual);
                }
            }
        }
        match self.out.wave {
            Some((r, c)) => {
                let r = px(r, k);
                match &mut self.wave {
                    Some((at, col, w)) if *at == r => {
                        if *col != c {
                            *col = c;
                            w.color(cx.gfx, c)?;
                        }
                    }
                    _ => {
                        if let Some(w) = self.wave.take() {
                            self.drop_part(&w.2.visual);
                        }
                        let w = Wave::new(cx.gfx, r, c)?;
                        kids.InsertAtTop(&w.visual)?;
                        self.wave = Some((r, c, w));
                    }
                }
            }
            None => {
                if let Some(w) = self.wave.take() {
                    self.drop_part(&w.2.visual);
                }
            }
        }
        match self.out.marquee.clone() {
            Some((r, t, s)) => {
                let r = px(r, k);
                if self.marquee.as_ref().is_none_or(|m| m.0 != r || m.1 != t) {
                    if let Some(m) = self.marquee.take() {
                        self.drop_part(&m.2.visual);
                    }
                    let m = Marquee::new(cx.gfx, r, k, &t, s)?;
                    kids.InsertAtTop(&m.visual)?;
                    self.marquee = Some((r, t, m));
                } else if let Some(m) = self.marquee.as_ref().filter(|_| other) {
                    m.2.again(&t, s)?;
                }
            }
            None => {
                if let Some(m) = self.marquee.take() {
                    self.drop_part(&m.2.visual);
                }
            }
        }
        match self.out.caret {
            Some(r) => {
                if self.caret.is_none() {
                    let c = Caret::new(cx.gfx, pal.accent)?;
                    kids.InsertAtTop(&c.visual)?;
                    self.caret = Some(c);
                }
                self.caret.as_ref().unwrap().place(px(r, k))?;
            }
            None => {
                if let Some(c) = self.caret.take() {
                    self.drop_part(&c.visual);
                }
            }
        }
        Ok(())
    }

    /// Match the sprites on screen with the ones the view declared: move, change, add, remove.
    fn sprites(&mut self, cx: &Cx, other: bool) -> Result<()> {
        let k = cx.scale;
        let kids = self.above.Children()?;
        let list = std::mem::take(&mut self.out.sprites);
        let first = self.sprites.is_empty();
        let mut old = std::mem::take(&mut self.sprites);
        for s in &list {
            let r = px(s.r, k);
            let was = old.remove(&s.key);
            let fresh = was.is_none();
            let mut live = was.unwrap_or(Live { sprite: s.clone(), pic: None, dot: None });
            let q = r.h / 2.0;
            match &s.draw {
                Drawn::Dot(col) => {
                    if live.dot.is_none() {
                        let f = Frame::new(cx.gfx, (self.size.w * 4.0, self.size.h * 2.0), 0.0, *col)?;
                        kids.InsertAtBottom(&f.visual)?;
                        live.dot = Some(f);
                    }
                    let d = live.dot.as_ref().unwrap();
                    if live.sprite.draw != s.draw {
                        d.color(cx.gfx, *col)?;
                    }
                    d.go(r, q, cx.motion.follow(), cx.motion.content_in())?;
                }
                _ => {
                    let changed = live.sprite.draw != s.draw || live.sprite.r.w != s.r.w;
                    if live.pic.is_none() {
                        let (holder, l) = (cx.gfx.compositor.CreateContainerVisual()?, cx.gfx.layer()?);
                        holder.Children()?.InsertAtTop(&l.visual)?;
                        kids.InsertAtTop(&holder)?;
                        live.pic = Some((holder, l));
                    }
                    let (holder, l) = live.pic.as_ref().unwrap();
                    if fresh || changed || other || l.stale() {
                        // Twice the pixels where the picture may grow.
                        let more = if s.magnify { 2.0 } else { 1.0 };
                        l.paint(s.r.w, s.r.h, k * more, |p| {
                            let a = p.area();
                            draw_sprite(p, &cx.pal, &s.draw, a)
                        })?;
                        l.stretch()?;
                        l.visual.SetSize(Vector2 { X: r.w, Y: r.h })?;
                        holder.SetSize(Vector2 { X: r.w, Y: r.h })?;
                    }
                    if fresh {
                        // It stands on the edge of the screen; the mark turns around its middle.
                        let ground = if s.draw == Drawn::Mark { r.h / 2.0 } else { self.ground(cx, r.h) };
                        l.visual.SetCenterPoint(Vector3 { X: r.w / 2.0, Y: ground, Z: 0.0 })?;
                    }
                    if fresh && s.magnify {
                        holder.SetCenterPoint(Vector3 { X: r.w / 2.0, Y: self.ground(cx, r.h), Z: 0.0 })?;
                        if cx.st.cfg.bar.magnify && !cx.motion.reduced {
                            cx.lens.attach(&holder.cast()?, 92.0 * k, GROWTH)?;
                        }
                    }
                    if self.held.as_deref() != Some(&s.key) {
                        glide(holder, r.x, r.y, cx.motion.follow().filter(|_| !fresh))?;
                    }
                    if fresh && !first {
                        fade(holder, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                        scale(&l.visual, Some(0.35), 1.0, cx.motion.bounce(), Duration::ZERO)?;
                    }
                }
            }
            live.sprite = s.clone();
            self.sprites.insert(s.key.clone(), live);
        }
        let out = cx.motion.popover();
        for (_, l) in old {
            let v: Visual = match (&l.pic, &l.dot) {
                (Some((holder, l)), _) => {
                    zoom(&l.visual, None, 0.4, out)?;
                    holder.cast()?
                }
                (_, Some(d)) => d.visual.cast()?,
                _ => continue,
            };
            fade(&v, None, 0.0, out, Duration::ZERO)?;
            self.gone.push((self.above.clone(), v, Instant::now() + out));
        }
        self.out.sprites = list;
        Ok(())
    }
    /// Put a held sprite under the pointer.
    pub fn carry(&self, key: &str, x: f32, k: f32) -> Result<()> {
        if let Some((l, s)) = self.sprites.get(key).and_then(|l| Some((l.pic.as_ref()?, &l.sprite))) {
            glide(&l.0, ((x - s.r.w / 2.0) * k).round(), (s.r.y * k).round(), None)?;
        }
        Ok(())
    }

    /// The side of a picture that is towards the edge of the screen.
    fn ground(&self, cx: &Cx, h: f32) -> f32 {
        if cx.st.cfg.bar.edge == Edge::Bottom {
            h
        } else {
            0.0
        }
    }
    /// Let a picture feel what happened to it.
    pub fn poke(&self, cx: &Cx, key: &str, p: Poke) -> Result<()> {
        let Some((_, l)) = self.sprites.get(key).and_then(|l| l.pic.as_ref()) else { return Ok(()) };
        let up = if cx.st.cfg.bar.edge == Edge::Bottom { cx.scale } else { -cx.scale };
        let v: Visual = l.visual.cast()?;
        match p {
            _ if cx.motion.reduced => Ok(()),
            Poke::Down => scale(&v, None, 0.8, cx.motion.feedback(), Duration::ZERO),
            Poke::Up => scale(&v, None, 1.0, cx.motion.bounce(), Duration::ZERO),
            Poke::Hop(_) if cx.motion.hop().is_zero() => scale(&v, None, 1.0, cx.motion.bounce(), Duration::ZERO),
            // A smaller hop takes less time.
            Poke::Hop(high) => play::hop(&v, high * up, cx.motion.hop().mul_f32((high / LEAP).sqrt().min(1.0))),
            Poke::Dip => play::dip(&v, 7.0 * up, cx.motion.bounce()),
        }
    }
    /// The pictures come out one after another, starting at the pointer. `x` is where that is on the page.
    pub fn emerge(&self, cx: &Cx, x: f32, after: Duration) -> Result<()> {
        let down = if cx.st.cfg.bar.edge == Edge::Bottom { 30.0 } else { -30.0 } * cx.scale;
        for l in self.sprites.values().filter(|l| l.sprite.magnify) {
            let Some((_, p)) = &l.pic else { continue };
            let far = (l.sprite.r.cx() - x).abs();
            let after = after + cx.motion.wave(far * 2.2);
            let on = cx.motion.emerge((1.0 - far / 400.0).max(0.0));
            go(&p.visual, h!("Offset.Y"), on.map(|_| down), 0.0, on, after)?;
            scale(&p.visual, on.map(|_| 0.3), 1.0, on, after)?;
        }
        Ok(())
    }
    /// The mark lies on its side while Start is open.
    pub fn turn(&mut self, cx: &Cx, on: bool) -> Result<()> {
        if std::mem::replace(&mut self.turned, on) == on {
            return Ok(());
        }
        match self.sprites.values().find(|l| l.sprite.draw == Drawn::Mark).and_then(|l| l.pic.as_ref()) {
            Some((_, l)) => go(&l.visual, h!("RotationAngleInDegrees"), None, if on { 90.0 } else { 0.0 }, cx.motion.panel(), Duration::ZERO),
            None => Ok(()),
        }
    }

    /// The bead a place belongs to.
    fn grip_of(&self, p: Place) -> Option<&Grip> {
        let (all, i) = match p {
            Place::Chrome(i) => (&self.grips, i),
            Place::Body(i) => (&self.body.as_ref()?.grips, i),
        };
        all.iter().find(|g| (g.of.spot..g.of.spot + g.of.spots).contains(&i))
    }
    /// Take hold of the bead of a place, or let go of it.
    pub fn hold(&self, cx: &Cx, p: Place, held: bool) -> Result<()> {
        match self.grip_of(p) {
            Some(g) => g.bead.hold(held, cx.motion.drop(held)),
            None => Ok(()),
        }
    }
    /// Is this place one of a choice, so that its bead can be pulled to another one?
    pub fn pulls(&self, p: Place) -> bool {
        self.grip_of(p).is_some_and(|g| g.of.hold == Hold::Choice)
    }
    /// Put the bead of a slider where `v` belongs, with nothing painted. Returns whether there is one.
    pub fn slide(&self, cx: &Cx, p: Place, v: f32) -> bool {
        let Some(g) = self.grip_of(p).filter(|g| g.of.hold == Hold::Slide) else { return false };
        let r = g.of.r;
        g.go(cx, (r.h / 2.0 + (r.w - r.h) * v) * cx.scale).is_ok()
    }
    /// Pull the bead of a choice to `x` on the page. Returns the place it would come to rest at.
    pub fn pull(&self, cx: &Cx, p: Place, x: f32) -> Option<Place> {
        let g = self.grip_of(p)?;
        let x = x - if let (Place::Body(_), Some(b)) = (p, &self.body) { b.area.x } else { 0.0 };
        let cells = g.of.cells();
        let x = x.clamp(cells.first()?.cx(), cells.last()?.cx());
        let _ = g.go(cx, (x - g.of.r.x) * cx.scale);
        let i = (0..cells.len()).min_by(|a, b| (cells[*a].cx() - x).abs().total_cmp(&(cells[*b].cx() - x).abs()))?;
        Some(match p {
            Place::Chrome(_) => Place::Chrome(g.of.spot + i),
            Place::Body(_) => Place::Body(g.of.spot + i),
        })
    }

    /// A place gives way under the finger and lights up from there; `None` when it is let go.
    pub fn press(&mut self, cx: &Cx, p: Place, at: Option<(f32, f32)>) -> Result<()> {
        let k = cx.scale;
        let frame = match p {
            Place::Chrome(_) => self.hover.as_ref(),
            Place::Body(_) => self.body.as_ref().map(|b| &b.hover),
        };
        if let Some(f) = frame {
            let (by, on) = if at.is_some() { (2.0 * k, cx.motion.feedback()) } else { (0.0, cx.motion.bounce()) };
            f.squeeze(by, on)?;
        }
        self.hold(cx, p, at.is_some())?;
        let time = cx.motion.bloom();
        let Some(((x, y), (r, q))) = at.zip(self.spot(p).and_then(|s| Some((s.r, s.glow?)))).filter(|_| !time.is_zero()) else { return Ok(()) };
        let c = cx.pal.glow;
        let light = c.alpha((c.a * 3.2).min(0.5));
        // Above what is painted, below what moves.
        let (host, above, x, y): (_, Visual, _, _) = match (p, &self.body) {
            (Place::Body(_), Some(b)) => (b.scroller.clone(), b.hover.visual.cast()?, x - b.area.x, y - b.area.y + b.scroll),
            _ => (self.root.clone(), self.chrome.visual.cast()?, x, y),
        };
        let v = play::bloom(cx.gfx, px(r, k), q * k, (x * k, y * k), light, time)?;
        host.Children()?.InsertAbove(&v, &above)?;
        self.gone.push((host, v.cast()?, Instant::now() + time));
        Ok(())
    }

    pub fn levels(&self, v: &[f32; 5], time: Duration) {
        if let Some(w) = &self.wave {
            let _ = w.2.set(v, time);
        }
    }
    pub fn has_wave(&self) -> bool {
        self.wave.is_some()
    }

    /// What is at a point of the page. Later spots lie on top of earlier ones.
    pub fn hit(&self, x: f32, y: f32) -> Option<Place> {
        if let Some(b) = self.body.as_ref().filter(|b| b.area.contains(x, y)) {
            let (bx, by) = (x - b.area.x, y - b.area.y + b.scroll);
            return b.out.spots.iter().rposition(|s| s.r.contains(bx, by)).map(Place::Body);
        }
        self.out.spots.iter().rposition(|s| s.r.contains(x, y)).map(Place::Chrome)
    }
    pub fn spot(&self, p: Place) -> Option<&Spot> {
        match p {
            Place::Chrome(i) => self.out.spots.get(i),
            Place::Body(i) => self.body.as_ref()?.out.spots.get(i),
        }
    }
    /// Where a spot is on the page, scrolling included.
    pub fn place(&self, p: Place) -> Option<Rect> {
        let r = self.spot(p)?.r;
        Some(match (p, &self.body) {
            (Place::Body(_), Some(b)) => r.offset(b.area.x, b.area.y - b.scroll),
            _ => r,
        })
    }
    /// Whether something in the scrolled part can be seen.
    pub fn in_view(&self, r: Rect) -> bool {
        self.body.as_ref().is_none_or(|b| r.bottom() > b.area.y + 2.0 && r.y < b.area.bottom() - 2.0)
    }
    /// All places in reading order: what is above the scrolled part, the part itself, the rest.
    pub fn order(&self) -> Vec<Place> {
        let chrome = (0..self.out.spots.len()).map(Place::Chrome);
        let Some(b) = &self.body else { return chrome.collect() };
        let (top, bottom): (Vec<_>, Vec<_>) = chrome.partition(|p| matches!(p, Place::Chrome(i) if self.out.spots[*i].r.y < b.area.y));
        top.into_iter().chain((0..b.out.spots.len()).map(Place::Body)).chain(bottom).collect()
    }
    /// The place of a field's text on the page and the size of its letters.
    pub fn edit(&self, f: Field) -> Option<(Rect, f32)> {
        let find = |o: &Out| o.edits.iter().find(|e| e.0 == f).map(|e| (e.1, e.2));
        find(&self.out).or_else(|| {
            let b = self.body.as_ref()?;
            find(&b.out).map(|(r, s)| (r.offset(b.area.x, b.area.y - b.scroll), s))
        })
    }
    /// The caret on the page, for input methods.
    pub fn caret(&self) -> Option<Rect> {
        self.out.caret.or_else(|| {
            let b = self.body.as_ref()?;
            b.out.caret.map(|r| r.offset(b.area.x, b.area.y - b.scroll))
        })
    }

    pub fn hover(&mut self, cx: &Cx, p: Option<Place>) -> Result<()> {
        let k = cx.scale;
        let glow = p.and_then(|p| self.spot(p).and_then(|s| Some((p, s.r, s.glow?))));
        let (time, spring) = (cx.motion.content_in().mul_f32(0.6), cx.motion.feedback());
        // Within a list the highlight slides, across the page it does not.
        let near = |f: &Frame, r: Rect| {
            spring.filter(|_| {
                f.at().is_some_and(|a| (a.w - r.w).abs() < 1.0 && (a.cx() - r.cx()).abs().min((a.cy() - r.cy()).abs()) < 1.0 && (a.cx() - r.cx()).hypot(a.cy() - r.cy()) < r.w.max(r.h) * 1.6)
            })
        };
        let mut done = [false; 2];
        match glow {
            Some((Place::Chrome(_), r, q)) => {
                if self.hover.is_none() {
                    let f = Frame::new(cx.gfx, (self.size.w, self.size.h), 0.0, cx.pal.glow)?;
                    self.root.Children()?.InsertAbove(&f.visual, &self.chrome.visual)?;
                    self.hover = Some(f);
                }
                let f = self.hover.as_ref().unwrap();
                let r = px(r, k);
                f.go(r, q * k, near(f, r), time)?;
                done[0] = true;
            }
            Some((Place::Body(_), r, q)) => {
                if let Some(b) = &self.body {
                    let r = px(r, k);
                    b.hover.go(r, q * k, near(&b.hover, r), time)?;
                    done[1] = true;
                }
            }
            None => {}
        }
        if let Some(f) = self.hover.as_ref().filter(|_| !done[0]) {
            f.hide(time)?;
        }
        if let Some(b) = self.body.as_ref().filter(|_| !done[1]) {
            b.hover.hide(time)?;
        }
        Ok(())
    }

    /// The frame that shows where the keyboard is.
    pub fn focus(&mut self, cx: &Cx, w: &What, p: Option<Place>) -> Result<()> {
        if let Some(f) = &self.focus {
            f.hide(Duration::ZERO)?;
        }
        if let Some(f) = self.body.as_ref().and_then(|b| b.focus.as_ref()) {
            f.hide(Duration::ZERO)?;
        }
        let Some((p, r, q)) = p.and_then(|p| self.spot(p).map(|s| (p, s.r, s.glow.unwrap_or(10.0)))) else { return Ok(()) };
        let k = cx.scale;
        let make = |w: f32, h: f32| Frame::new(cx.gfx, (w, h), (2.0 * k).round(), cx.pal.text);
        match p {
            Place::Chrome(_) => {
                if self.focus.is_none() {
                    let f = make(self.size.w, self.size.h)?;
                    self.root.Children()?.InsertAtTop(&f.visual)?;
                    self.focus = Some(f);
                }
                self.focus.as_ref().unwrap().go(px(r, k), q * k, None, Duration::ZERO)
            }
            Place::Body(_) => {
                let Some(b) = &mut self.body else { return Ok(()) };
                if b.focus.is_none() {
                    let f = make(b.area.w * k, b.total * k)?;
                    b.scroller.Children()?.InsertAtTop(&f.visual)?;
                    b.focus = Some(f);
                }
                b.focus.as_ref().unwrap().go(px(r, k), q * k, None, Duration::ZERO)?;
                b.show(cx, w, r)
            }
        }
    }

    /// Bring what is selected in the scrolled part into view.
    pub fn reveal(&mut self, cx: &Cx, w: &What) -> Result<()> {
        match self.body.as_mut().and_then(|b| Some((b.out.ring?.0, b))) {
            Some((r, b)) => b.show(cx, w, r),
            None => Ok(()),
        }
    }
    /// Returns whether there was anything to scroll. The pointer may be anywhere on the page.
    pub fn scroll(&mut self, cx: &Cx, w: &What, by: f32) -> Result<bool> {
        let spring = cx.motion.follow().map(|s| Spring::new(s.omega, 1.0));
        match self.body.as_mut().filter(|b| b.limit() > 0.0) {
            Some(b) => b.go(cx, w, b.scroll + by, spring).map(|_| true),
            None => Ok(false),
        }
    }

    fn leave(&self, time: Duration) -> Result<()> {
        fade(&self.root, None, 0.0, time, Duration::ZERO)?;
        fade(&self.above, None, 0.0, time, Duration::ZERO)
    }
    fn remove(&self, glass: &Glass) {
        let _ = glass.content.Children().and_then(|c| c.Remove(&self.root));
        let _ = glass.above.Children().and_then(|c| c.Remove(&self.above));
    }
    fn tick(&mut self, now: Instant) -> Option<Instant> {
        // Touching the compositor without need would wake this thread again, forever.
        self.gone.retain(|(host, v, t)| {
            if now >= *t {
                let _ = host.Children().and_then(|c| c.Remove(v));
            }
            now < *t
        });
        self.gone.iter().map(|g| g.2).min()
    }
}

pub struct Surface {
    pub what: What,
    key: views::Key,
    /// The list under the chrome changed since anyone asked: places have new numbers.
    pub swapped: bool,
    pub glass: Glass,
    pub page: Page,
    old: Vec<(Page, Instant)>,
    /// Where it is or is heading, in units of the interface.
    pub rect: Rect,
    pub curve: Curve,
    /// Its colours. They suit what is behind it.
    pub pal: Palette,
    /// Since when it has been waiting for an edge in those, so as to turn light or dark all at once.
    pub awaits: Option<Instant>,
    /// What that was judged by, and other ones that suit better by now.
    pub judged: Option<(u64, Rect)>,
    pub better: Option<Palette>,
    /// When it last turned from light to dark or back.
    pub turned: Option<Instant>,
    pub mood: Mood,
    /// When its colours last went a step further.
    pub inked: Option<Instant>,
}

/// How long glass waits for its edge before it turns light or dark without.
const PATIENCE: Duration = Duration::from_millis(150);

/// Keeps glass from changing its colours with every scene of a film behind it.
#[derive(Default)]
pub struct Mood {
    /// What was there last, point by point, and since when it has been much the same.
    seen: Vec<f32>,
    still: Option<Instant>,
    /// When all the shade around its letters was last needed.
    needed: Option<Instant>,
    /// When anything at all moved there last, and since when it has been light.
    stirred: Option<Instant>,
    light: Option<Instant>,
    /// When it was last light for a moment only, and until when not to trust it because that has happened again.
    brief: Option<Instant>,
    wary: Option<Instant>,
}
impl Mood {
    /// Whether it may go from `is` to `new` now, with `seen` behind it (`jobs::lights`). If not, when to ask again. `quick`: every
    /// change there is seen, and at once, and not only what a look now and then happens to find. Then a page that has just come up is
    /// soon told from a film: that never stands still altogether.
    pub fn wait(&mut self, now: Instant, is: &Palette, new: &Palette, seen: Vec<f32>, quick: bool) -> Option<Instant> {
        const SURE: Duration = Duration::from_millis(2500);
        const SOON: Duration = Duration::from_millis(250);
        const SHORT: Duration = Duration::from_millis(1200);
        const CALM: Duration = Duration::from_secs(5);
        const WARY: Duration = Duration::from_secs(10);
        let moved = self.seen.iter().zip(&seen).map(|(a, b)| (a - b).abs()).sum::<f32>() / seen.len().max(1) as f32;
        if self.seen.len() != seen.len() || moved > 0.02 {
            self.still = Some(now);
        }
        if self.seen.len() != seen.len() || moved > 0.012 {
            self.stirred = Some(now);
        }
        self.seen = seen;
        self.wary = self.wary.filter(|t| *t > now);
        let quiet = self.stirred.filter(|_| quick && self.wary.is_none()).map(|t| t + SOON);
        let until = if is.dark != new.dark {
            // Light glass is for what is light and stays so. As soon as that is over it goes back, or it would be a grey slab. Dark
            // glass is fine in front of anything that moves.
            self.still.filter(|_| !new.dark).map_or(now, |t| quiet.map_or(t + SURE, |q| q.min(t + SURE)))
        } else if new.halo.a >= is.halo.a && new.pale == is.pale {
            // More of it is wanted at once, or letters are lost.
            self.needed = Some(now);
            return None;
        } else {
            self.needed.map_or(now, |t| t + CALM)
        };
        if until > now {
            return Some(until);
        }
        self.needed = Some(now);
        if is.dark && !new.dark {
            self.light = Some(now);
        } else if new.dark && self.light.take().is_some_and(|t| t + SHORT > now) && self.brief.replace(now).is_some_and(|t| t + WARY > now) {
            self.wary = Some(now + WARY);
        }
        None
    }
}

/// A picture of what is behind, ready to be shown in any piece of glass on the screen.
pub struct View {
    pub id: u64,
    pub scenery: crate::jobs::Scenery,
    /// For light and for dark glass.
    pub soft: [Layer; 2],
}
/// What the edge has been worked out for: where the glass was, in front of which scene, whether in a hurry, and how
/// strongly tinted (as bits) and how cut.
pub type Bent = (Rect, u64, bool, (u32, optics::Cut));
/// What a piece of glass shows of the things behind it.
#[derive(Default)]
pub struct Curve {
    /// What the screen showed just before the glass came.
    pub shot: Option<Rc<View>>,
    /// The last look behind it, for as long as looks go elsewhere.
    pub kept: Option<Rc<View>>,
    /// The scene in the middle, by number.
    pub lens: Option<u64>,
    pub shown: Option<Bent>,
    pub asked: Option<(u64, Bent)>,
    /// One for the colours that are coming.
    pub ready: Option<(smooth_platform::image::Pixels, Bent)>,
    /// Its edge shows moving pictures instead of all this, and these.
    pub moving: Option<u64>,
    /// There is only light in its edge, over what Windows blurs.
    pub rim: Option<Rim>,
    /// Windows have come, gone or moved since that `shot` was taken.
    pub past: Option<u64>,
    /// What was noted last about its edge, in a copy on trial.
    pub said: Option<String>,
}
/// Glass that has the same light in its edge.
#[derive(Clone, Copy, PartialEq)]
pub struct Rim {
    pub wide: u32,
    pub radius: u32,
    pub dark: bool,
    pub cut: optics::Cut,
}

impl Surface {
    /// `anchor`: the point that stays while the glass grows.
    pub fn new(cx: &Cx, style: &GlassStyle, overlay: (f32, f32), what: &What, r: Rect, anchor: (f32, f32)) -> Result<Surface> {
        let glass = Glass::new(cx.gfx, overlay)?;
        if matches!(what, What::Menu(_)) {
            glass.over()?;
        }
        glass.style(style, &cx.pal)?;
        glass.set_anchor(anchor.0, anchor.1)?;
        let mut s = Surface {
            what: what.clone(),
            key: views::key(cx.st, what),
            swapped: false,
            page: Page::new(cx, &glass)?,
            glass,
            old: vec![],
            rect: r,
            curve: Curve::default(),
            pal: cx.pal,
            awaits: None,
            judged: None,
            turned: None,
            mood: Mood::default(),
            inked: None,
            better: None,
        };
        s.glass.move_to(s.shape(cx, r), None)?;
        s.page.paint(cx, &s.glass, what, r, false)?;
        Ok(s)
    }
    fn shape(&self, cx: &Cx, r: Rect) -> Shape {
        Shape { rect: px(r, cx.scale), radius: views::radius(&self.what, r.h) * cx.scale }
    }
    /// Show `what` at `r`. Paints only when `dirty` touches what is shown.
    pub fn update(&mut self, cx: &Cx, what: &What, r: Rect, dirty: u32, spring: Option<Spring>) -> Result<()> {
        let cx = &cx.on(self.pal);
        let key = views::key(cx.st, what);
        let mut change = views::change(&self.key, &key);
        let other = self.what != *what;
        if change == views::Change::InPlace && other && !views::flows(&self.what, what) {
            change = views::Change::Page;
        }
        self.what = what.clone();
        let sized = (px(r, cx.scale).w, px(r, cx.scale).h) != (self.page.size.w, self.page.size.h);
        if change == views::Change::Content {
            // The chrome is painted again where it stands; only the list cross-fades.
            self.key = key;
            self.swapped = true;
            self.page.paint(cx, &self.glass, what, r, true)?;
        } else if change == views::Change::Page {
            self.key = key;
            let ring = self.page.ring.as_ref().and_then(|f| f.at());
            let mut next = Page::new(cx, &self.glass)?;
            // The selection frame crosses over from the old page.
            if let Some(at) = ring {
                let f = Frame::new(cx.gfx, (px(r, cx.scale).w, px(r, cx.scale).h), (2.0 * cx.scale).round(), cx.pal.accent)?;
                f.go(at, 12.0 * cx.scale, None, Duration::ZERO)?;
                next.root.Children()?.InsertAtTop(&f.visual)?;
                next.size = px(r, cx.scale);
                self.glass.pin(&next.root.cast()?, next.size.w, next.size.h)?;
                self.glass.pin(&next.above.cast()?, next.size.w, next.size.h)?;
                next.ring = Some(f);
            }
            next.paint(cx, &self.glass, what, r, false)?;
            let (out, into) = (cx.motion.content_out(), cx.motion.content_in());
            if !into.is_zero() {
                let (ax, ay) = self.glass.anchor();
                for v in [&next.root, &next.above] {
                    fade(v, Some(0.0), 1.0, into, out.mul_f32(0.5))?;
                    // It opens up together with the glass.
                    v.SetCenterPoint(Vector3 { X: next.size.w * ax, Y: next.size.h * ay, Z: 0.0 })?;
                    zoom(v, Some(0.95), 1.0, into * 3)?;
                }
            }
            let was = std::mem::replace(&mut self.page, next);
            was.leave(out)?;
            self.old.push((was, Instant::now() + out));
        } else if sized || other || dirty & views::topics(what) != 0 {
            self.page.paint(cx, &self.glass, what, r, false)?;
        }
        self.rect = r;
        self.glass.move_to(self.shape(cx, r), spring)
    }
    /// Somewhere else, at once, with nothing painted anew. The edge follows as fast as it can be worked out.
    pub fn carry(&mut self, cx: &Cx, r: Rect) -> Result<()> {
        self.rect = r;
        self.glass.move_to(self.shape(cx, r), None)
    }
    /// Colours or sizes changed: start over, without a transition.
    pub fn redo(&mut self, cx: &Cx, style: &GlassStyle) -> Result<()> {
        (self.curve.lens, self.curve.shown, self.curve.ready, self.judged) = (None, None, None, None);
        self.again(cx, style, Duration::ZERO)
    }
    /// Other colours suit it better. The old ones fade away.
    pub fn recolour(&mut self, cx: &Cx, style: &GlassStyle, time: Duration) -> Result<()> {
        let Some(pal) = self.better else { return Ok(()) };
        if pal.dark != self.pal.dark || time.is_zero() {
            (self.better, self.awaits) = (None, None);
            if pal.dark != self.pal.dark && !time.is_zero() {
                self.turned = Some(Instant::now());
            }
            self.pal = pal;
            return self.again(cx, style, time);
        }
        // Still as light or dark as it was. Then the page stays and is painted again where it stands, in a few small steps. Another
        // one that fades in while this one goes would let all that is written blink.
        let next = self.pal.toward(&pal, INK);
        self.inked = Some(Instant::now());
        self.better = Some(pal).filter(|p| *p != next);
        if next.pale != self.pal.pale {
            self.glass.restyle(style, &next, time)?;
        }
        self.pal = next;
        self.page.paint(&cx.on(next), &self.glass, &self.what, self.rect, false)
    }
    /// The colours its edge is to have: those that are coming, if it only waits for that.
    pub fn coming(&self) -> Palette {
        self.better.filter(|_| self.awaits.is_some()).unwrap_or(self.pal)
    }
    /// Whether it should wait before it turns light or dark. `ready`: its edge is there in the new colours, or needs none. It does not
    /// wait for long.
    pub fn waits(&mut self, now: Instant, ready: bool) -> bool {
        if self.better.is_none_or(|p| p.dark == self.pal.dark) {
            (self.awaits, self.curve.ready) = (None, None);
            return false;
        }
        if ready {
            self.awaits = None;
            return false;
        }
        now < *self.awaits.get_or_insert(now) + PATIENCE
    }
    /// When its colours may go a step further, if they have to.
    pub fn next_ink(&self) -> Option<Instant> {
        if let (Some(t), Some(_)) = (self.awaits, self.better) {
            return Some(t + PATIENCE);
        }
        self.better.map(|_| self.inked.map_or_else(Instant::now, |t| t + INK_STEP))
    }
    fn again(&mut self, cx: &Cx, style: &GlassStyle, time: Duration) -> Result<()> {
        let cx = &cx.on(self.pal);
        self.glass.restyle(style, &cx.pal, time)?;
        for (p, _) in self.old.drain(..) {
            p.remove(&self.glass);
        }
        let mut next = Page::new(cx, &self.glass)?;
        // What is held stays in the hand, even if holding it is what changed the colours.
        next.grips = std::mem::take(&mut self.page.grips);
        next.paint(cx, &self.glass, &self.what, self.rect, false)?;
        // The old page keeps its beads until it has gone.
        self.page.grips = std::mem::take(&mut next.left);
        if let (Some(b), Some(held)) = (&mut next.body, self.page.body.as_ref().map(|b| &b.grips)) {
            for (new, old) in b.grips.iter().filter_map(|n| Some((n, held.iter().find(|o| o.key == n.key)?))) {
                new.bead.resume(&old.bead, cx.motion.follow())?;
            }
        }
        if let (Some(b), Some(old)) = (&mut next.body, &self.page.body) {
            b.resume(cx, &self.what, old.scroll)?;
        }
        next.turned = self.page.turned;
        // The new letters are there before the glass has quite changed, and the old ones do not linger under them: halfway
        // between light and dark neither could be read for long.
        for v in [&next.root, &next.above].into_iter().filter(|_| !time.is_zero()) {
            fade(v, Some(0.0), 1.0, time.mul_f32(0.7), Duration::ZERO)?;
        }
        let was = std::mem::replace(&mut self.page, next);
        if time.is_zero() {
            was.remove(&self.glass);
        } else {
            was.leave(time / 2)?;
            self.old.push((was, Instant::now() + time));
        }
        Ok(())
    }
    /// A point of the overlay as a point of the page, if it is on this glass.
    pub fn local(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        self.rect.contains(x, y).then_some((x - self.rect.x, y - self.rect.y))
    }
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let glass = &self.glass;
        self.old.retain(|(p, t)| {
            if now >= *t {
                p.remove(glass);
            }
            now < *t
        });
        let a = self.glass.tick(now).ok().flatten();
        let b = self.page.tick(now);
        self.old.iter().map(|o| o.1).chain(a).chain(b).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A film with a cut every now and then, looked at as often as `live` does.
    #[test]
    fn glass_in_front_of_a_film_keeps_calm() {
        let dark = Palette::new(true, smooth_core::color::rgb(0x7aa2f7), 0.0);
        let light = Palette::new(false, smooth_core::color::rgb(0x7aa2f7), 0.0);
        let grey = |v: f32| Color { r: v, g: v, b: v, a: 1.0 };
        let shaded = dark.over(grey(0.3), grey(0.9));
        let (start, look) = (Instant::now(), Duration::from_millis(700));
        // What suits each scene, each of 2.8 s: bright spots and none, and sometimes all of it is bright.
        let film = [dark, shaded, dark, light, shaded, light, light, dark, light, shaded];
        let (mut is, mut mood, mut turns, mut shades) = (dark, Mood::default(), 0, 0);
        for i in 0..100u32 {
            let new = film[(i / 4) as usize % film.len()];
            // Something always moves a little.
            if mood.wait(start + look * i, &is, &new, vec![0.03 * (i % 2) as f32; 8], false).is_none() && new != is {
                turns += (new.dark != is.dark) as u32;
                shades += (new.dark == is.dark) as u32;
                is = new;
            }
        }
        assert_eq!(turns, 0, "in 70 seconds");
        assert!(shades < 12, "{shades}");
        // A white page that stays is another matter.
        let t = start + Duration::from_secs(100);
        assert!(mood.wait(t, &dark, &light, vec![1.0; 8], false).is_some());
        assert!(mood.wait(t + look, &dark, &light, vec![1.0; 8], false).is_some());
        assert!(mood.wait(t + look * 4, &dark, &light, vec![1.0; 8], false).is_none());
        // And light glass turns dark at once.
        assert!(mood.wait(t + look * 5, &light, &dark, vec![0.0; 8], false).is_none());
        let t = t + Duration::from_secs(20);
        assert!(mood.wait(t, &shaded, &shaded, vec![0.5; 8], false).is_none());
        assert_eq!(mood.wait(t + Duration::from_secs(1), &shaded, &dark, vec![0.5; 8], false), Some(t + Duration::from_secs(5)));
        assert!(mood.wait(t + Duration::from_secs(5), &shaded, &dark, vec![0.5; 8], false).is_none());
    }
    /// The same where every change is seen at once.
    #[test]
    fn a_page_is_soon_told_from_a_film() {
        let dark = Palette::new(true, smooth_core::color::rgb(0x7aa2f7), 0.0);
        let light = Palette::new(false, smooth_core::color::rgb(0x7aa2f7), 0.0);
        let (start, ms) = (Instant::now(), Duration::from_millis);
        // What was seen, from when on, and what suits it. Returns when the glass turned.
        let run = |mood: &mut Mood, from: u64, to: u64, seen: &dyn Fn(u64) -> (f32, bool)| {
            let (mut is, mut turns) = (if seen(from).1 { light } else { dark }, vec![]);
            for t in (from..to).step_by(50) {
                let (v, bright) = seen(t);
                let new = if bright { light } else { dark };
                if mood.wait(start + ms(t), &is, &new, vec![v; 8], true).is_none() && new.dark != is.dark {
                    is = new;
                    turns.push(t);
                }
            }
            turns
        };
        // A white page comes up, in a few steps, and is gone after ten seconds.
        let page = |t: u64| match t {
            0..1000 | 11000.. => (0.1, false),
            1000..1200 => (0.8 + (t - 1000) as f32 / 1000.0, true),
            _ => (1.0, true),
        };
        let turns = run(&mut Mood::default(), 0, 15000, &page);
        assert!(turns.len() == 2 && (1200..=1450).contains(&turns[0]) && turns[1] == 11000, "{turns:?}");
        // A film with bright scenes that never quite stand still.
        let film = |t: u64| (if (t / 2000).is_multiple_of(2) { 0.1 } else { 0.9 } + (t / 100 % 3) as f32 * 0.03, t / 2000 % 2 == 1);
        assert!(run(&mut Mood::default(), 0, 60000, &film).is_empty());
        // One with bright pictures that do stand still, for a second each: it is taken in twice, and then no more for a while.
        let slides = |t: u64| (if (t / 1000).is_multiple_of(2) { 0.1 } else { 0.9 }, t / 1000 % 2 == 1);
        assert_eq!(run(&mut Mood::default(), 0, 13000, &slides).len(), 4);
        // One that comes up only once for a moment does not hold up the next.
        let twice = |t: u64| (if (1000..1800).contains(&t) || t >= 4000 { 0.9 } else { 0.1 }, (1000..1800).contains(&t) || t >= 4000);
        let turns = run(&mut Mood::default(), 0, 8000, &twice);
        assert!(turns.len() == 3 && turns[2] < 4400, "{turns:?}");
    }
    #[test]
    fn strips_meet_without_sharing_a_pixel() {
        for screen in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
            for size in [0.88, 1.0, 1.14, 1.3] {
                let k: f32 = screen * size;
                for i in 0..20 {
                    let (y, h) = strip(i, 1e5, k);
                    let next = strip(i + 1, 1e5, k).0;
                    assert_eq!((y * k).round() + (h * k).ceil(), (next * k).round(), "strip {i} at {k}");
                    assert!(((y * k) - (y * k).round()).abs() < 0.01);
                }
            }
        }
    }
}
