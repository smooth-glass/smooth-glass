//! A piece of glass: backdrop, tint, rim, shadow and content that all follow one shape.
//!
//! The shape is five numbers in one property set. Springs run on those numbers inside the
//! compositor, and everything else is an expression of them, so no part can lag behind another.
use crate::gfx::{Gfx, Layer};
use smooth_motion::{Animated, Spring};
use smooth_shapes::color::{Color, Palette, BEVEL};
use smooth_shapes::{rect, Rect};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Foundation::{IReference, PropertyValue, TimeSpan};
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

pub fn ui_color(c: Color) -> windows::UI::Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    windows::UI::Color { A: q(c.a), R: q(c.r), G: q(c.g), B: q(c.b) }
}
pub fn single(v: f32) -> Result<IReference<f32>> {
    PropertyValue::CreateSingle(v)?.cast()
}
pub fn span(d: Duration) -> TimeSpan {
    TimeSpan { Duration: (d.as_nanos() / 100) as i64 }
}

/// Relative to what it is put on, from the upper left to the lower right or straight down.
/// `from`: the colours it has at first, and how long it takes to lose them.
fn gradient(c: &Compositor, stops: &[(f32, Color)], diagonal: bool, from: Option<(&[(f32, Color)], Duration)>) -> Result<CompositionLinearGradientBrush> {
    let b = c.CreateLinearGradientBrush()?;
    b.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
    b.SetEndPoint(Vector2 { X: if diagonal { 1.0 } else { 0.0 }, Y: 1.0 })?;
    let from = from.filter(|f| f.0.len() == stops.len() && !f.1.is_zero());
    for (i, (at, col)) in stops.iter().enumerate() {
        let stop = c.CreateColorGradientStopWithOffsetAndColor(*at, ui_color(*col))?;
        if let Some((old, time)) = from.filter(|f| f.0[i].1 != *col) {
            let a = c.CreateColorKeyFrameAnimation()?;
            a.InsertKeyFrame(0.0, ui_color(old[i].1))?;
            a.InsertKeyFrameWithEasingFunction(1.0, ui_color(*col), &ease(c)?)?;
            a.SetDuration(span(time))?;
            stop.StartAnimation(h!("Color"), &a)?;
        }
        b.ColorStops()?.Append(&stop)?;
    }
    Ok(b)
}

/// How the glass is made; shared by all pieces on one screen.
#[derive(Clone, Copy, PartialEq)]
pub enum Backdrop {
    /// A blurred picture of what is behind, set with `Glass::lens`.
    Clear,
    Solid,
}

pub struct GlassStyle {
    pub backdrop: Backdrop,
    pub shadow: CompositionNineGridBrush,
    pub shadow_reach: f32,
    scale: f32,
}

impl GlassStyle {
    pub fn new(gfx: &Rc<Gfx>, backdrop: Backdrop, scale: f32, strength: f32) -> Result<GlassStyle> {
        let (reach, corner) = ((34.0 * scale).round(), (22.0 * scale).round());
        let inset = reach + corner;
        let n = (inset * 2.0) as u32 + 2;
        let px = shadow_pixels(n, reach, corner, strength);
        let layer = gfx.layer()?;
        layer.paint(n as f32, n as f32, 1.0, |p| p.raw(n, n, &px))?;
        layer.stretch()?;
        let nine = gfx.compositor.CreateNineGridBrush()?;
        nine.SetInsets(inset)?;
        nine.SetSource(layer.brush())?;
        Ok(GlassStyle { backdrop, shadow: nine, shadow_reach: reach, scale })
    }
}

/// How far the shadow lies below the glass, in parts of its reach.
const DROP: f32 = 0.18;

fn shadow_pixels(n: u32, reach: f32, corner: f32, strength: f32) -> Vec<u8> {
    let half = n as f32 / 2.0;
    let edge = half - reach;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (px, py) = ((x as f32 + 0.5 - half).abs(), (y as f32 + 0.5 - half).abs());
            let from = |px: f32, py: f32| {
                let (qx, qy) = (px - edge + corner, py - edge + corner);
                qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner
            };
            let d = from(px, py);
            // Wide and faint. Glass lets the light through, so it hardly throws a shadow.
            let soft = (1.0 - (d / reach + 0.12).clamp(0.0, 1.0)).powi(3) * 0.17;
            // None under the glass itself, which can be seen through. It hangs that much higher than its shadow.
            let under = from(px, (y as f32 + 0.5 - half + (reach * DROP).round()).abs());
            let a = (soft * strength).clamp(0.0, 1.0) * ((under + corner * 0.4) / (corner * 0.2)).clamp(0.0, 1.0);
            out.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
    out
}

/// Where a piece of glass is, in physical pixels of its overlay. `ax`/`ay` say which point of it
/// stays put while it grows: `(0.5, 1.0)` is the middle of the bottom edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub radius: f32,
}

pub struct Glass {
    gfx: Rc<Gfx>,
    pub root: ContainerVisual,
    props: CompositionPropertySet,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    /// Holds what lies under the edge, and is cut out a little smaller than the glass as soon as there is one (`i` in `props`). The
    /// compositor softens the outline of every picture on its own. Where a pixel is half covered, half of each picture below would
    /// be seen through the one above: on round corners that was a row of dark pixels.
    inner: ContainerVisual,
    shadow: SpriteVisual,
    /// What is behind, bent by the curved edge. Painted once the glass lies still.
    edge: RefCell<Vec<(Layer, CompositionNineGridBrush)>>,
    /// The blurred picture behind, and the one before it while they change places.
    lenses: RefCell<Vec<SpriteVisual>>,
    /// What is behind it as it moves, with the edge already bent. Covers everything below while there is such a picture.
    moving: SpriteVisual,
    /// The edge is out of sight, because the moving picture is over it and has one of its own.
    covered: Cell<bool>,
    /// Light caught by the rounded inner edge.
    bevel: ShapeVisual,
    rim: ShapeVisual,
    /// Clipped to the shape; its origin is the overlay's origin.
    pub content: ContainerVisual,
    /// Not clipped; its origin is the overlay's origin too.
    pub above: ContainerVisual,
    anchor: Cell<(f32, f32)>,
    values: RefCell<[Animated; 5]>,
    visible: Cell<bool>,
    pressed: Cell<bool>,
    lifted: Cell<Animated>,
    fade_until: Cell<Option<Instant>>,
    /// The colours it has now.
    worn: Cell<Option<Palette>>,
}

/// How many pixels what lies under the edge stays inside the outline: past the soft ones, also on a corner.
const UNDER: f32 = 1.5;
const NAMES: [&HSTRING; 5] = [h!("px"), h!("py"), h!("w"), h!("h"), h!("r")];

impl Glass {
    pub fn new(gfx: &Rc<Gfx>, overlay: (f32, f32)) -> Result<Glass> {
        let c = &gfx.compositor;
        let props = c.CreatePropertySet()?;
        for n in NAMES.iter().chain(&[h!("ax"), h!("ay"), h!("i")]) {
            props.InsertScalar(n, 0.0)?;
        }
        let expr = |e: &HSTRING| -> Result<ExpressionAnimation> {
            let x = c.CreateExpressionAnimationWithExpression(e)?;
            x.SetReferenceParameter(h!("g"), &props)?;
            Ok(x)
        };
        const POS: &str = "Vector2(g.px - g.w * g.ax, g.py - g.h * g.ay)";
        let pos2 = expr(&HSTRING::from(POS))?;
        let pos3 = expr(&HSTRING::from("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?;
        let size = expr(h!("Vector2(g.w, g.h)"))?;
        let radius = expr(h!("Vector2(Min(g.r, g.h / 2), Min(g.r, g.h / 2))"))?;

        let geo = c.CreateRoundedRectangleGeometry()?;
        geo.StartAnimation(h!("Offset"), &pos2)?;
        geo.StartAnimation(h!("Size"), &size)?;
        geo.StartAnimation(h!("CornerRadius"), &radius)?;

        let root = c.CreateContainerVisual()?;
        let shadow = c.CreateSpriteVisual()?;
        let body = c.CreateContainerVisual()?;
        body.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        body.SetClip(&c.CreateGeometricClipWithGeometry(&geo)?)?;
        let inner = c.CreateContainerVisual()?;
        inner.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        let less = c.CreateRoundedRectangleGeometry()?;
        less.StartAnimation(h!("Offset"), &expr(h!("Vector2(g.px - g.w * g.ax + g.i, g.py - g.h * g.ay + g.i)"))?)?;
        less.StartAnimation(h!("Size"), &expr(h!("Vector2(Max(g.w - g.i * 2, 0), Max(g.h - g.i * 2, 0))"))?)?;
        less.StartAnimation(h!("CornerRadius"), &expr(h!("Vector2(Max(Min(g.r, g.h / 2) - g.i, 0), Max(Min(g.r, g.h / 2) - g.i, 0))"))?)?;
        inner.SetClip(&c.CreateGeometricClipWithGeometry(&less)?)?;
        body.Children()?.InsertAtTop(&inner)?;
        let (backdrop, tint) = (c.CreateSpriteVisual()?, c.CreateSpriteVisual()?);
        for v in [&backdrop, &tint] {
            v.StartAnimation(h!("Offset"), &pos3)?;
            v.StartAnimation(h!("Size"), &size)?;
            inner.Children()?.InsertAtTop(v)?;
        }
        let bevel = c.CreateShapeVisual()?;
        bevel.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        let moving = c.CreateSpriteVisual()?;
        moving.SetOpacity(0.0)?;
        body.Children()?.InsertAtTop(&moving)?;
        body.Children()?.InsertAtTop(&bevel)?;
        let content = c.CreateContainerVisual()?;
        body.Children()?.InsertAtTop(&content)?;
        let above = c.CreateContainerVisual()?;

        let rim = c.CreateShapeVisual()?;
        rim.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        let line = c.CreateRoundedRectangleGeometry()?;
        line.StartAnimation(h!("Offset"), &expr(h!("Vector2(g.px - g.w * g.ax + 0.5, g.py - g.h * g.ay + 0.5)"))?)?;
        line.StartAnimation(h!("Size"), &expr(h!("Vector2(Max(g.w - 1, 0), Max(g.h - 1, 0))"))?)?;
        line.StartAnimation(h!("CornerRadius"), &expr(h!("Vector2(Min(g.r, g.h / 2) - 0.5, Min(g.r, g.h / 2) - 0.5)"))?)?;
        let shape = c.CreateSpriteShapeWithGeometry(&line)?;
        shape.SetStrokeThickness(1.0)?;
        rim.Shapes()?.Append(&shape)?;

        let kids = root.Children()?;
        kids.InsertAtTop(&shadow)?;
        kids.InsertAtTop(&body)?;
        kids.InsertAtTop(&rim)?;
        kids.InsertAtTop(&above)?;
        root.SetIsVisible(false)?;
        Ok(Glass {
            gfx: gfx.clone(),
            root,
            props,
            backdrop,
            tint,
            inner,
            shadow,
            edge: RefCell::new(vec![]),
            lenses: RefCell::new(vec![]),
            moving,
            covered: Cell::new(false),
            bevel,
            rim,
            content,
            above,
            anchor: Cell::new((0.0, 0.0)),
            values: RefCell::new([Animated::new(0.0); 5]),
            visible: Cell::new(false),
            pressed: Cell::new(false),
            lifted: Cell::new(Animated::new(0.0)),
            fade_until: Cell::new(None),
            worn: Cell::new(None),
        })
    }

    /// A formula in which `g` is the shape.
    fn expr(&self, e: &HSTRING) -> Result<ExpressionAnimation> {
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(e)?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        Ok(x)
    }

    pub fn style(&self, s: &GlassStyle, p: &Palette) -> Result<()> {
        self.restyle(s, p, Duration::ZERO)
    }
    /// The same, but the colours it had until now go over into the new ones.
    pub fn restyle(&self, s: &GlassStyle, p: &Palette, time: Duration) -> Result<()> {
        let was = self.worn.replace(Some(*p)).filter(|_| !time.is_zero());
        let c = &self.gfx.compositor;
        self.backdrop.SetBrush(&c.CreateColorBrushWithColor(ui_color(p.solid))?)?;
        if s.backdrop == Backdrop::Solid {
            self.backdrop.SetOpacity(1.0)?;
            self.props.InsertScalar(h!("i"), 0.0)?;
            for v in self.lenses.borrow_mut().drain(..) {
                v.Parent()?.Children()?.Remove(&v)?;
            }
            for (l, _) in self.edge.borrow_mut().drain(..) {
                l.visual.Parent()?.Children()?.Remove(&l.visual)?;
            }
        }
        let expr = |e: &HSTRING| self.expr(e);
        self.tint.SetBrush(&gradient(c, &p.body(), false, was.as_ref().map(|w| w.body()).as_ref().map(|w| (&w[..], time)))?)?;
        self.rim.Shapes()?.GetAt(0)?.cast::<CompositionSpriteShape>()?.SetStrokeBrush(&gradient(c, &p.light(1.0), true, was.as_ref().map(|w| w.light(1.0)).as_ref().map(|w| (&w[..], time)))?)?;
        self.bevel(s, p, was.as_ref(), time)?;

        self.shadow.SetBrush(&s.shadow)?;
        let r = s.shadow_reach;
        self.shadow.StartAnimation(h!("Offset"), &expr(&HSTRING::from(format!("Vector3(g.px - g.w * g.ax - {r}, g.py - g.h * g.ay - {r} + {}, 0)", (r * DROP).round())))?)?;
        self.shadow.StartAnimation(h!("Size"), &expr(&HSTRING::from(format!("Vector2(g.w + {}, g.h + {})", r * 2.0, r * 2.0)))?)
    }

    /// Only the colour of the glass itself, for while someone tries out how strong it should be.
    pub fn tinge(&self, p: &Palette) -> Result<()> {
        self.tint.SetBrush(&gradient(&self.gfx.compositor, &p.body(), false, None)?)
    }
    /// Rings inside the rim, each fainter than the one before. Without transparency there is nothing to bend.
    fn bevel(&self, s: &GlassStyle, p: &Palette, was: Option<&Palette>, time: Duration) -> Result<()> {
        let c = &self.gfx.compositor;
        let shapes = self.bevel.Shapes()?;
        shapes.Clear()?;
        if matches!(s.backdrop, Backdrop::Solid) {
            return Ok(());
        }
        for (from, width, k) in BEVEL {
            let (i, width) = ((from + width / 2.0) * s.scale, width * s.scale);
            let line = c.CreateRoundedRectangleGeometry()?;
            line.StartAnimation(h!("Offset"), &self.expr(&HSTRING::from(format!("Vector2(g.px - g.w * g.ax + {i}, g.py - g.h * g.ay + {i})")))?)?;
            line.StartAnimation(h!("Size"), &self.expr(&HSTRING::from(format!("Vector2(Max(g.w - {0}, 0), Max(g.h - {0}, 0))", i * 2.0)))?)?;
            line.StartAnimation(h!("CornerRadius"), &self.expr(&HSTRING::from(format!("Vector2(Max(Min(g.r, g.h / 2) - {i}, 0), Max(Min(g.r, g.h / 2) - {i}, 0))")))?)?;
            let shape = c.CreateSpriteShapeWithGeometry(&line)?;
            shape.SetStrokeThickness(width)?;
            shape.SetStrokeBrush(&gradient(c, &p.light(k), true, was.map(|w| w.light(k)).as_ref().map(|w| (&w[..], time)))?)?;
            shapes.Append(&shape)?;
        }
        Ok(())
    }

    pub fn resize_overlay(&self, w: f32, h: f32) -> Result<()> {
        let s = Vector2 { X: w, Y: h };
        self.bevel.SetSize(s)?;
        self.inner.SetSize(s)?;
        self.rim.SetSize(s)?;
        self.content.Parent()?.cast::<Visual>()?.SetSize(s)
    }

    /// Tie content of size `w`×`h` to the resting point: while the glass grows from its bottom
    /// edge the content stays on that edge and is only uncovered.
    pub fn pin(&self, v: &Visual, w: f32, h: f32) -> Result<()> {
        v.SetSize(Vector2 { X: w, Y: h })?;
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3(g.px - {w} * g.ax, g.py - {h} * g.ay, 0)")))?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        v.StartAnimation(h!("Offset"), &x)
    }

    /// Show a blurred picture in the glass. It stays where it is on the screen while the glass moves over it, so nothing
    /// has to be done for that. `at` is the part of the overlay it covers.
    pub fn lens(&self, picture: &CompositionSurfaceBrush, at: Rect, time: Duration) -> Result<()> {
        let v = self.gfx.compositor.CreateSpriteVisual()?;
        v.SetBrush(picture)?;
        // The glass may rise a little, and takes along what is in it.
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3({}, {} - root.Offset.Y, 0)", at.x, at.y)))?;
        x.SetReferenceParameter(h!("root"), &self.root)?;
        v.StartAnimation(h!("Offset"), &x)?;
        v.SetSize(Vector2 { X: at.w, Y: at.h })?;
        let mut all = self.lenses.borrow_mut();
        let kids = self.tint.Parent()?.Children()?;
        // The last one stays underneath until this one has come up.
        while all.len() > 1 {
            kids.Remove(&all.remove(0))?;
        }
        kids.InsertBelow(&v, &self.tint)?;
        if !time.is_zero() && !all.is_empty() {
            fade(&v, Some(0.0), 1.0, time, Duration::ZERO)?;
        }
        all.push(v);
        // Nothing of the plain colour is to be seen any more, not even where the outline is soft.
        self.backdrop.SetOpacity(0.0)
    }
    /// Show a picture of what is behind it that somebody keeps up to date, or no longer. `at` is where it lies on the screen.
    pub fn moving(&self, picture: Option<(&CompositionSurfaceBrush, Rect)>, time: Duration) -> Result<()> {
        if let Some((b, at)) = picture {
            let v = &self.moving;
            v.SetBrush(b)?;
            v.SetSize(Vector2 { X: at.w, Y: at.h })?;
            let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3({}, {} - root.Offset.Y, 0)", at.x, at.y)))?;
            x.SetReferenceParameter(h!("root"), &self.root)?;
            v.StartAnimation(h!("Offset"), &x)?;
        }
        let on = picture.is_some();
        if self.covered.replace(on) != on {
            if let Some((l, _)) = self.edge.borrow().last() {
                if on {
                    // Not before the new one is quite there.
                    fade(&l.visual, Some(1.0), 0.0, Duration::from_millis(30), time)?;
                } else {
                    fade(&l.visual, None, 1.0, Duration::ZERO, Duration::ZERO)?;
                }
            }
        }
        fade(&self.moving, None, on as u8 as f32, time, Duration::ZERO)
    }
    /// Show what the edge does to the picture behind. It takes the shape of the glass, whatever that is just now, so a
    /// picture for the shape of a moment ago still fits while the glass opens. Its corners and sides stay as wide as they are:
    /// a pill grows to many times its height, and stretched like that its edge would cover the whole panel. `keep` says how much
    /// of the picture that is, from each side, and `k` how many pixels of the screen one of its points stands for.
    pub fn bend(&self, (w, h): (u32, u32), px: &[u8], keep: f32, k: f32, time: Duration) -> Result<()> {
        let mut all = self.edge.borrow_mut();
        let kids = self.bevel.Parent()?.Children()?;
        if all.len() < 2 {
            let l = self.gfx.layer()?;
            kids.InsertBelow(&l.visual, &self.moving)?;
            l.visual.StartAnimation(h!("Offset"), &self.expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
            all.insert(0, (l, self.gfx.compositor.CreateNineGridBrush()?));
        }
        let first = all.len() == 1;
        let (l, nine) = all.remove(0);
        l.paint(w as f32, h as f32, 1.0, |p| p.raw(w, h, px))?;
        l.stretch()?;
        nine.SetSource(l.brush())?;
        nine.SetInsets(keep)?;
        nine.SetInsetScales(k)?;
        // Two corners need room beside each other also while it shrinks.
        let fits = self.expr(&HSTRING::from(format!("{k} * Clamp(Min(g.w, g.h) / {}, 0.01, 1)", (2.0 * keep * k).max(1.0))))?;
        for n in [h!("LeftInsetScale"), h!("TopInsetScale"), h!("RightInsetScale"), h!("BottomInsetScale")] {
            // Without it the corners only lie over each other for a moment.
            let _ = nine.StartAnimation(n, &fits);
        }
        l.visual.SetBrush(&nine)?;
        l.visual.StartAnimation(h!("Size"), &self.expr(h!("Vector2(g.w, g.h)"))?)?;
        kids.Remove(&l.visual)?;
        kids.InsertBelow(&l.visual, &self.moving)?;
        self.props.InsertScalar(h!("i"), UNDER)?;
        let covered = self.covered.get();
        let time = if first || covered { Duration::ZERO } else { time };
        fade(&l.visual, Some(0.0), !covered as u8 as f32, time, Duration::ZERO)?;
        if let Some((old, _)) = all.last() {
            if time.is_zero() {
                fade(&old.visual, None, 0.0, time, Duration::ZERO)?;
            } else {
                fade(&old.visual, Some(1.0), 0.0, time / 2, time)?;
            }
        }
        all.push((l, nine));
        Ok(())
    }

    fn numbers(&self, s: Shape) -> [f32; 5] {
        let (ax, ay) = self.anchor.get();
        [s.rect.x + s.rect.w * ax, s.rect.y + s.rect.h * ay, s.rect.w, s.rect.h, s.radius]
    }

    /// Change the resting point without moving anything.
    pub fn set_anchor(&self, ax: f32, ay: f32) -> Result<()> {
        if self.anchor.get() == (ax, ay) {
            return Ok(());
        }
        let now = Instant::now();
        let shape = self.shape(now);
        self.anchor.set((ax, ay));
        self.props.InsertScalar(h!("ax"), ax)?;
        self.props.InsertScalar(h!("ay"), ay)?;
        self.move_to(shape, None)
    }

    /// Head for a shape. `None` jumps there.
    pub fn move_to(&self, s: Shape, spring: Option<Spring>) -> Result<()> {
        let now = Instant::now();
        let target = self.numbers(s);
        let mut vals = self.values.borrow_mut();
        for (i, a) in vals.iter_mut().enumerate() {
            if a.target() == target[i] && (spring.is_some() || a.settled(now)) {
                continue;
            }
            drive(&self.gfx.compositor, &self.props, NAMES[i], a, target[i], spring, now)?;
        }
        Ok(())
    }
    /// Push the width and the height, in parts of where they are heading for each second. Only the outline gives: what is
    /// behind the glass and what stands on it stay as they are.
    pub fn give(&self, by: (f32, f32), spring: Option<Spring>) -> Result<()> {
        let now = Instant::now();
        let mut vals = self.values.borrow_mut();
        for (i, by) in [(2, by.0), (3, by.1)] {
            if by != 0.0 && spring.is_some() {
                let to = vals[i].target();
                vals[i].push(now, by * to);
                drive(&self.gfx.compositor, &self.props, NAMES[i], &mut vals[i], to, spring, now)?;
            }
        }
        Ok(())
    }
    /// Where it is on screen right now.
    pub fn shape(&self, now: Instant) -> Shape {
        let v = self.values.borrow();
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| v[i].value(now));
        let (ax, ay) = self.anchor.get();
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }
    pub fn target(&self) -> Shape {
        let v = self.values.borrow();
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| v[i].target());
        let (ax, ay) = self.anchor.get();
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }
    /// How long until nothing of it is more than a pixel from where it belongs.
    pub fn left(&self, now: Instant) -> Duration {
        self.values.borrow().iter().map(|v| v.left(now, 1.0)).max().unwrap_or_default()
    }
    pub fn settled(&self, now: Instant) -> bool {
        self.values.borrow().iter().all(|v| v.settled(now))
    }
    pub fn visible(&self) -> bool {
        self.visible.get()
    }
    pub fn show(&self) -> Result<()> {
        self.visible.set(true);
        self.fade_until.set(None);
        self.root.SetIsVisible(true)?;
        fade(&self.root, None, 1.0, Duration::ZERO, Duration::ZERO)?;
        scale(&self.root, None, 1.0, None, Duration::ZERO)
    }
    pub fn hide(&self) -> Result<()> {
        self.visible.set(false);
        self.fade_until.set(None);
        self.root.SetIsVisible(false)
    }
    /// Give way a little under the finger.
    pub fn press(&self, down: bool, on: Option<Spring>) -> Result<()> {
        if self.pressed.replace(down) == down {
            return Ok(());
        }
        let r = self.target().rect;
        self.root.SetCenterPoint(Vector3 { X: r.cx(), Y: r.cy(), Z: 0.0 })?;
        scale(&self.root, None, if down { 0.955 } else { 1.0 }, on, Duration::ZERO)
    }
    /// Rise towards the pointer by `dy` pixels; 0 to lie down again. What is behind stays where it is.
    pub fn lift(&self, dy: f32, on: Option<Spring>) -> Result<()> {
        let mut a = self.lifted.get();
        if a.target() == dy {
            return Ok(());
        }
        a.go(Instant::now(), dy, on);
        self.lifted.set(a);
        go(&self.root, h!("Offset.Y"), None, dy, on, Duration::ZERO)
    }
    /// How far it has risen.
    pub fn rise(&self, now: Instant) -> f32 {
        let a = self.lifted.get();
        if self.rising(now) {
            a.value(now)
        } else {
            a.target()
        }
    }
    pub fn rising(&self, now: Instant) -> bool {
        !self.lifted.get().left(now, 0.3).is_zero()
    }
    /// The point that stays while the glass grows, for expressions about it.
    pub(crate) fn rest(&self, v: &Visual) -> Result<()> {
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(h!("Vector3(g.px, g.py, 0)"))?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        v.StartAnimation(h!("CenterPoint"), &x)
    }
    pub fn anchor(&self) -> (f32, f32) {
        self.anchor.get()
    }
    /// Fade and scale in from the point nearest its owner.
    pub fn pop_in(&self, from: (f32, f32), time: Duration) -> Result<()> {
        self.show()?;
        if time.is_zero() {
            return Ok(());
        }
        self.root.SetCenterPoint(Vector3 { X: from.0, Y: from.1, Z: 0.0 })?;
        fade(&self.root, Some(0.0), 1.0, time, Duration::ZERO)?;
        zoom(&self.root, Some(0.93), 1.0, time)
    }
    pub fn pop_out(&self, time: Duration) -> Result<()> {
        if time.is_zero() || !self.visible() {
            return self.hide();
        }
        self.visible.set(false);
        self.fade_until.set(Some(Instant::now() + time));
        fade(&self.root, None, 0.0, time, Duration::ZERO)?;
        zoom(&self.root, None, 0.96, time)
    }
    /// On its way out, but still to be seen.
    pub fn leaving(&self) -> bool {
        self.fade_until.get().is_some()
    }
    /// Finish a `pop_out`. Returns when to call again.
    pub fn tick(&self, now: Instant) -> Result<Option<Instant>> {
        match self.fade_until.get() {
            Some(t) if now >= t => self.hide().map(|_| None),
            other => Ok(other),
        }
    }
}

/// Run one number on a spring in the compositor, starting from where it is and how fast it moves.
pub fn drive(c: &Compositor, props: &CompositionPropertySet, name: &HSTRING, a: &mut Animated, target: f32, spring: Option<Spring>, now: Instant) -> Result<()> {
    let from = a.value(now);
    let v = a.go(now, target, spring);
    match spring {
        Some(s) if !a.settled(now) => {
            let x = c.CreateSpringScalarAnimation()?;
            x.SetDampingRatio(s.zeta)?;
            x.SetPeriod(span(s.period()))?;
            x.SetInitialValue(&single(from)?)?;
            x.SetInitialVelocity(v)?;
            x.SetFinalValue(&single(target)?)?;
            props.StartAnimation(name, &x)
        }
        _ => {
            props.InsertScalar(name, target)?;
            put(props, name, target)
        }
    }
}

pub fn fade(v: &impl Interface, from: Option<f32>, to: f32, time: Duration, delay: Duration) -> Result<()> {
    let v: Visual = v.cast()?;
    if time.is_zero() {
        v.SetOpacity(to)?;
        return put(&v, h!("Opacity"), to);
    }
    let c = v.Compositor()?;
    let a = c.CreateScalarKeyFrameAnimation()?;
    if let Some(f) = from {
        a.InsertKeyFrame(0.0, f)?;
    }
    a.InsertKeyFrameWithEasingFunction(1.0, to, &ease(&c)?)?;
    a.SetDuration(span(time))?;
    if !delay.is_zero() {
        a.SetDelayTime(span(delay))?;
        a.SetDelayBehavior(AnimationDelayBehavior::SetInitialValueBeforeDelay)?;
    }
    v.StartAnimation(h!("Opacity"), &a)
}

/// Both sides of a visual's size, each animated on its own: other movements touch only one of them.
const SIDES: [&HSTRING; 2] = [h!("Scale.X"), h!("Scale.Y")];

pub fn zoom(v: &impl Interface, from: Option<f32>, to: f32, time: Duration) -> Result<()> {
    let v: Visual = v.cast()?;
    let c = v.Compositor()?;
    let a = c.CreateScalarKeyFrameAnimation()?;
    if let Some(f) = from {
        a.InsertKeyFrame(0.0, f)?;
    }
    a.InsertKeyFrameWithEasingFunction(1.0, to, &ease(&c)?)?;
    a.SetDuration(span(time.max(Duration::from_millis(1))))?;
    SIDES.iter().try_for_each(|n| v.StartAnimation(n, &a))
}

/// Set one number of something that may be moving, at once. An animation surely takes the place of
/// the one before. A value set after stopping that one can get lost, because the compositor skips
/// what it believes to be there already and does not know where the animation has got to.
pub fn put(o: &impl Interface, name: &HSTRING, v: f32) -> Result<()> {
    let o: CompositionObject = o.cast()?;
    let a = o.Compositor()?.CreateScalarKeyFrameAnimation()?;
    a.InsertKeyFrame(0.0, v)?;
    a.InsertKeyFrame(1.0, v)?;
    a.SetDuration(span(Duration::from_millis(1)))?;
    o.StartAnimation(name, &a)
}

/// Send one number of something to a value: on a spring that starts from where it is, as fast as it
/// moves, or from `from`; without a spring at once. It sets out `after` a while.
pub fn go(o: &impl Interface, name: &HSTRING, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    let o: CompositionObject = o.cast()?;
    let c = o.Compositor()?;
    // A spring without a way to go would not even start, and leave everything as it is.
    let Some(s) = on.filter(|_| from != Some(to)) else {
        return put(&o, name, to);
    };
    let a = c.CreateSpringScalarAnimation()?;
    a.SetDampingRatio(s.zeta)?;
    a.SetPeriod(span(s.period()))?;
    a.SetFinalValue(&single(to)?)?;
    if let Some(f) = from {
        a.SetInitialValue(&single(f)?)?;
    }
    if !after.is_zero() {
        a.SetDelayTime(span(after))?;
        a.SetDelayBehavior(AnimationDelayBehavior::SetInitialValueBeforeDelay)?;
    }
    o.StartAnimation(name, &a)
}
pub fn scale(v: &impl Interface, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    SIDES.iter().try_for_each(|n| go(v, n, from, to, on, after))
}

/// Quick start, long soft landing.
pub fn ease(c: &Compositor) -> Result<CubicBezierEasingFunction> {
    c.CreateCubicBezierEasingFunction(Vector2 { X: 0.16, Y: 1.0 }, Vector2 { X: 0.3, Y: 1.0 })
}
