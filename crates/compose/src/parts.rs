//! Small things that move on top of painted content. The compositor runs all of them; once
//! started they cost the program nothing. Sizes are physical pixels.
use crate::gfx::{Gfx, Layer};
use crate::glass::{fade, go, put, span, ui_color};
use crate::painter::TextStyle;
use smooth_motion::{Animated, Spring};
use smooth_shapes::color::Color;
use smooth_shapes::{rect, Rect};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

/// Move a visual to a place, on a spring or at once.
pub fn glide(v: &impl Interface, x: f32, y: f32, on: Option<Spring>) -> Result<()> {
    let v: Visual = v.cast()?;
    match on {
        Some(s) => {
            go(&v, h!("Offset.X"), None, x, Some(s), Duration::ZERO)?;
            go(&v, h!("Offset.Y"), None, y, Some(s), Duration::ZERO)
        }
        None => {
            v.SetOffset(v3(x, y))?;
            put(&v, h!("Offset.X"), x)?;
            put(&v, h!("Offset.Y"), y)
        }
    }
}

/// A rounded outline or highlight that glides from place to place.
pub struct Frame {
    pub visual: ShapeVisual,
    geo: CompositionRoundedRectangleGeometry,
    shape: CompositionSpriteShape,
    line: f32,
    at: Cell<Option<Rect>>,
}

impl Frame {
    /// `line`: thickness of the outline; 0 for a filled highlight.
    pub fn new(gfx: &Gfx, area: (f32, f32), line: f32, col: Color) -> Result<Frame> {
        let c = &gfx.compositor;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(area.0, area.1))?;
        visual.SetOpacity(0.0)?;
        let geo = c.CreateRoundedRectangleGeometry()?;
        let shape = c.CreateSpriteShapeWithGeometry(&geo)?;
        if line > 0.0 {
            shape.SetStrokeThickness(line)?;
        }
        visual.Shapes()?.Append(&shape)?;
        let f = Frame { visual, geo, shape, line, at: Cell::new(None) };
        f.color(gfx, col)?;
        Ok(f)
    }
    pub fn color(&self, gfx: &Gfx, col: Color) -> Result<()> {
        let b = gfx.compositor.CreateColorBrushWithColor(ui_color(col))?;
        if self.line > 0.0 {
            self.shape.SetStrokeBrush(&b)
        } else {
            self.shape.SetFillBrush(&b)
        }
    }
    pub fn at(&self) -> Option<Rect> {
        self.at.get()
    }
    /// Glides when it is already showing, otherwise appears in place.
    pub fn go(&self, r: Rect, radius: f32, on: Option<Spring>, time: Duration) -> Result<()> {
        let was = self.at.replace(Some(r));
        if was == Some(r) {
            return Ok(());
        }
        let i = self.line / 2.0;
        let a = r.inset(i, i);
        let q = (radius - i).max(0.0).min(a.w / 2.0).min(a.h / 2.0);
        self.geo.SetCornerRadius(v2(q, q))?;
        match on.filter(|_| was.is_some()) {
            Some(k) => self.shape_to(a, k)?,
            None => {
                self.geo.SetOffset(v2(a.x, a.y))?;
                self.geo.SetSize(v2(a.w, a.h))?;
                Self::parts(a).into_iter().try_for_each(|(n, v)| put(&self.geo, n, v))?;
            }
        }
        if was.is_none() {
            fade(&self.visual, None, 1.0, time, Duration::ZERO)?;
        }
        Ok(())
    }
    fn shape_to(&self, a: Rect, on: Spring) -> Result<()> {
        Self::parts(a).into_iter().try_for_each(|(n, v)| go(&self.geo, n, None, v, Some(on), Duration::ZERO))
    }
    fn parts(a: Rect) -> [(&'static HSTRING, f32); 4] {
        [(h!("Offset.X"), a.x), (h!("Offset.Y"), a.y), (h!("Size.X"), a.w), (h!("Size.Y"), a.h)]
    }
    /// Draw in by `by` under a finger, and out again with 0.
    pub fn squeeze(&self, by: f32, on: Option<Spring>) -> Result<()> {
        let i = self.line / 2.0 + by;
        match (self.at.get(), on) {
            (Some(r), Some(s)) => self.shape_to(r.inset(i, i), s),
            _ => Ok(()),
        }
    }
    pub fn hide(&self, time: Duration) -> Result<()> {
        if self.at.take().is_some() {
            fade(&self.visual, None, 0.0, time, Duration::ZERO)?;
        }
        Ok(())
    }
}

/// How a bead looks and how it gives. Sizes are physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Build {
    /// The control it belongs to.
    pub area: (f32, f32),
    /// The bead at rest, and the radius of its corners.
    pub size: (f32, f32),
    pub radius: f32,
    /// How much wider and higher it is while it is held, in parts of its size.
    pub grow: (f32, f32),
    /// What lies on both sides of it ends at its edge. For a switch instead: how far its middle goes, from off to on. Then the
    /// first of the two pictures lies over all of the other, and is seen as much as it is on.
    pub switch: Option<(f32, f32)>,
    /// Room around the picture of the bead at rest, for its shadow.
    pub margin: f32,
}
/// How much a moving bead gets longer and thinner, for each pixel it is ahead of itself, and how far that goes.
const LONGER: (f32, f32) = (0.35, 0.35);
const THINNER: (f32, f32) = (0.12, 0.16);
/// How much larger things look through it while it is held.
const ENLARGE: f32 = 0.1;

impl Build {
    /// Width and height as formulas of `p`.
    fn formulas(&self) -> (String, String) {
        let ((w, h), (gw, gh)) = (self.size, self.grow);
        (format!("({w} * (1 + {gw} * p.g) + Min(Abs(p.cx - p.lg) * {}, {}))", LONGER.0, w * LONGER.1), format!("({h} * (1 + {gh} * p.g) - Min(Abs(p.cx - p.lg) * {}, {}))", THINNER.0, h * THINNER.1))
    }
    /// The same, worked out: how large it is, held as far as `g` and `ahead` of itself.
    pub fn at(&self, g: f32, ahead: f32) -> (f32, f32) {
        let ((w, h), (gw, gh)) = (self.size, self.grow);
        (w * (1.0 + gw * g) + (ahead.abs() * LONGER.0).min(w * LONGER.1), h * (1.0 + gh * g) - (ahead.abs() * THINNER.0).min(h * THINNER.1))
    }
}
/// The pictures a bead is put together from. All but the last three are as large as the control.
pub struct Skin<'a> {
    pub before: &'a CompositionSurfaceBrush,
    pub after: &'a CompositionSurfaceBrush,
    /// What is seen inside, if that is not in the last picture already.
    pub inside: Option<&'a CompositionSurfaceBrush>,
    /// The bead at rest, and as clear glass.
    pub rest: &'a CompositionSurfaceBrush,
    pub glass: &'a CompositionSurfaceBrush,
}

/// The part of a slider, a switch or a choice that is held and moved. At rest it is solid. Held it turns into a drop of clear
/// glass that swells, and moving it gets longer. The compositor works all of it out from three numbers: where the bead is,
/// where a slower one is that follows it, and how firmly it is held.
pub struct Bead {
    pub visual: ContainerVisual,
    pub build: Build,
    props: CompositionPropertySet,
    /// `cx`, `lg`, `g`.
    now: Cell<[Animated; 3]>,
}
const PULLS: [&HSTRING; 3] = [h!("cx"), h!("lg"), h!("g")];

impl Bead {
    pub fn new(gfx: &Gfx, build: Build, skin: &Skin, x: f32) -> Result<Bead> {
        let c = &gfx.compositor;
        let props = c.CreatePropertySet()?;
        for (n, v) in PULLS.iter().zip([x, x, 0.0]) {
            props.InsertScalar(n, v)?;
        }
        let expr = |e: String| -> Result<ExpressionAnimation> {
            let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
            e.SetReferenceParameter(h!("p"), &props)?;
            Ok(e)
        };
        let (w, h) = build.formulas();
        let mid = build.area.1 / 2.0;
        let visual = c.CreateContainerVisual()?;
        visual.SetSize(v2(build.area.0, build.area.1))?;
        let kids = visual.Children()?;
        let whole = |b: &CompositionSurfaceBrush| -> Result<SpriteVisual> {
            let v = c.CreateSpriteVisual()?;
            v.SetSize(v2(build.area.0, build.area.1))?;
            v.SetBrush(b)?;
            Ok(v)
        };
        if let Some((off, on)) = build.switch {
            kids.InsertAtTop(&whole(skin.after)?)?;
            let v = whole(skin.before)?;
            v.StartAnimation(h!("Opacity"), &expr(format!("Clamp((p.cx - {off}) / {}, 0, 1)", on - off))?)?;
            kids.InsertAtTop(&v)?;
        } else {
            // Only what is beside the bead, for it can be seen through.
            for (b, side, e) in
                [(skin.before, h!("RightInset"), format!("Clamp({0} - p.cx + {w} / 2, 0, {0})", build.area.0)), (skin.after, h!("LeftInset"), format!("Clamp(p.cx + {w} / 2, 0, {0})", build.area.0))]
            {
                let v = whole(b)?;
                let clip = c.CreateInsetClip()?;
                clip.StartAnimation(side, &expr(e)?)?;
                v.SetClip(&clip)?;
                kids.InsertAtTop(&v)?;
            }
        }
        // It fades away as the glass takes its place.
        let around = |b: &CompositionSurfaceBrush, m: f32, seen: &str| -> Result<SpriteVisual> {
            let v = c.CreateSpriteVisual()?;
            v.SetBrush(b)?;
            v.StartAnimation(h!("Offset"), &expr(format!("Vector3(p.cx - {w} / 2 - {m}, {mid} - {h} / 2 - {m}, 0)"))?)?;
            v.StartAnimation(h!("Size"), &expr(format!("Vector2({w} + {0}, {h} + {0})", m * 2.0))?)?;
            v.StartAnimation(h!("Opacity"), &expr(seen.into())?)?;
            Ok(v)
        };
        kids.InsertAtTop(&around(skin.rest, build.margin, "Clamp(1 - p.g * 1.2, 0, 1)")?)?;
        if let Some(b) = skin.inside {
            let geo = c.CreateRoundedRectangleGeometry()?;
            geo.StartAnimation(h!("Offset"), &expr(format!("Vector2(p.cx - {w} / 2, {mid} - {h} / 2)"))?)?;
            geo.StartAnimation(h!("Size"), &expr(format!("Vector2({w}, {h})"))?)?;
            let q = format!("Min({} * (1 + Max(p.g, 0)), {h} / 2)", build.radius);
            geo.StartAnimation(h!("CornerRadius"), &expr(format!("Vector2({q}, {q})"))?)?;
            let body = c.CreateContainerVisual()?;
            body.SetSize(v2(build.area.0, build.area.1))?;
            body.SetClip(&c.CreateGeometricClipWithGeometry(&geo)?)?;
            let v = whole(b)?;
            v.StartAnimation(h!("CenterPoint"), &expr(format!("Vector3(p.cx, {mid}, 0)"))?)?;
            v.StartAnimation(h!("Scale"), &expr(format!("Vector3(1 + {ENLARGE} * p.g, 1 + {ENLARGE} * p.g, 1)"))?)?;
            body.Children()?.InsertAtTop(&v)?;
            kids.InsertAtTop(&body)?;
        }
        kids.InsertAtTop(&around(skin.glass, 0.0, "Clamp(p.g * 1.4, 0, 1)")?)?;
        Ok(Bead { visual, build, props, now: Cell::new([Animated::new(x), Animated::new(x), Animated::new(0.0)]) })
    }
    fn send(&self, i: usize, to: f32, on: Option<Spring>) -> Result<()> {
        let mut all = self.now.get();
        if all[i].target() == to {
            return Ok(());
        }
        let c = self.props.Compositor()?;
        crate::glass::drive(&c, &self.props, PULLS[i], &mut all[i], to, on, Instant::now())?;
        self.now.set(all);
        Ok(())
    }
    /// Its middle goes to `x`, and it follows itself there on a softer spring.
    pub fn go(&self, x: f32, on: Option<Spring>, soft: Option<Spring>) -> Result<()> {
        self.send(0, x, on)?;
        self.send(1, x, soft)
    }
    pub fn hold(&self, held: bool, on: Option<Spring>) -> Result<()> {
        self.send(2, held as u8 as f32, on)
    }
    pub fn held(&self) -> bool {
        self.now.get()[2].target() > 0.5
    }
    /// Take over from one that looked different, wherever that is in its movement.
    pub fn resume(&self, old: &Bead, on: Option<Spring>) -> Result<()> {
        let now = Instant::now();
        for (i, a) in old.now.get().into_iter().enumerate() {
            self.send(i, a.value(now), None)?;
            self.send(i, a.target(), on)?;
        }
        Ok(())
    }
    /// Fade out towards the edges of a scrolled view, like the strips under it. `y` is its place on the scroller.
    pub fn soften(&self, scroller: &Visual, y: f32, view: f32, soft: f32) -> Result<()> {
        let mid = y + self.build.area.1 / 2.0;
        let e = self
            .visual
            .Compositor()?
            .CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Clamp(({mid} + s.Offset.Y) / {soft}, 0, 1) * Clamp(({} - s.Offset.Y) / {soft}, 0, 1)", view - mid)))?;
        e.SetReferenceParameter(h!("s"), scroller)?;
        self.visual.StartAnimation(h!("Opacity"), &e)
    }
}

/// Bars that dance to the music.
pub struct Wave {
    pub visual: ShapeVisual,
    props: CompositionPropertySet,
    shapes: Vec<CompositionSpriteShape>,
}
const BAR: [&HSTRING; 5] = [h!("a"), h!("b"), h!("c"), h!("d"), h!("e")];

impl Wave {
    pub fn new(gfx: &Gfx, r: Rect, col: Color) -> Result<Wave> {
        let c = &gfx.compositor;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        let props = c.CreatePropertySet()?;
        let step = r.w / BAR.len() as f32;
        let w = (step * 0.62).round().max(2.0);
        let mut shapes = vec![];
        for (i, n) in BAR.iter().enumerate() {
            props.InsertScalar(n, 0.0)?;
            let geo = c.CreateRoundedRectangleGeometry()?;
            geo.SetCornerRadius(v2(w / 2.0, w / 2.0))?;
            let x = (i as f32 * step + (step - w) / 2.0).round();
            let tall = format!("({w} + ({} - {w}) * p.{n})", r.h);
            for (name, e) in [(h!("Size"), format!("Vector2({w}, {tall})")), (h!("Offset"), format!("Vector2({x}, ({} - {tall}) / 2)", r.h))] {
                let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
                e.SetReferenceParameter(h!("p"), &props)?;
                geo.StartAnimation(name, &e)?;
            }
            let s = c.CreateSpriteShapeWithGeometry(&geo)?;
            visual.Shapes()?.Append(&s)?;
            shapes.push(s);
        }
        let w = Wave { visual, props, shapes };
        w.color(gfx, col)?;
        Ok(w)
    }
    pub fn color(&self, gfx: &Gfx, col: Color) -> Result<()> {
        let b = gfx.compositor.CreateColorBrushWithColor(ui_color(col))?;
        self.shapes.iter().try_for_each(|s| s.SetFillBrush(&b))
    }
    /// Loudness of each bar, 0–1; it is reached in `time`.
    pub fn set(&self, levels: &[f32; 5], time: Duration) -> Result<()> {
        let c = self.props.Compositor()?;
        for (n, v) in BAR.iter().zip(levels) {
            let a = c.CreateScalarKeyFrameAnimation()?;
            a.InsertKeyFrameWithEasingFunction(1.0, v.clamp(0.0, 1.0), &c.CreateLinearEasingFunction()?)?;
            a.SetDuration(span(time))?;
            self.props.StartAnimation(n, &a)?;
        }
        Ok(())
    }
}

/// A line of text too long for its place, passing by with soft edges.
pub struct Marquee {
    pub visual: SpriteVisual,
    text: Layer,
    _mask: Layer,
    /// How long one round of the text is, and the size and scale of what is seen of it.
    size: (f32, f32, f32, f32),
}
impl Marquee {
    /// The edge on the left lies before the text, so its first letter is whole at rest.
    const SOFT: f32 = 8.0;
    pub fn new(gfx: &Rc<Gfx>, r: Rect, scale: f32, text: &str, style: TextStyle) -> Result<Marquee> {
        let c = &gfx.compositor;
        const SOFT: f32 = Marquee::SOFT;
        let r = rect(r.x - SOFT * scale, r.y, r.w + SOFT * scale, r.h);
        let one = gfx.shared.measure(text, style.size, style.weight, None).0.ceil() + 36.0;
        let (w, h) = (r.w / scale, r.h / scale);
        let line = gfx.layer()?;
        let size = (one, w, h, scale);
        Self::write(&line, size, text, style)?;
        let mask = gfx.layer()?;
        mask.paint(w, h, scale, |p| {
            let white = Color::WHITE;
            p.fill_gradient(p.area(), 0.0, &[(0.0, white.alpha(0.0)), (SOFT / w, white), (0.9, white), (1.0, white.alpha(0.0))], true)
        })?;
        let b = c.CreateMaskBrush()?;
        b.SetSource(line.brush())?;
        b.SetMask(mask.brush())?;
        let visual = c.CreateSpriteVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        visual.SetBrush(&b)?;
        // Rest, pass by, rest again.
        let a = c.CreateScalarKeyFrameAnimation()?;
        let linear = c.CreateLinearEasingFunction()?;
        let (rest, go) = (3.0, one / 32.0);
        a.InsertKeyFrame(0.0, 0.0)?;
        a.InsertKeyFrame(rest / (rest + go), 0.0)?;
        a.InsertKeyFrameWithEasingFunction(1.0, -(one * scale).round(), &linear)?;
        a.SetDuration(span(Duration::from_secs_f32(rest + go)))?;
        a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        line.brush().StartAnimation(h!("Offset.X"), &a)?;
        Ok(Marquee { visual, text: line, _mask: mask, size })
    }
    fn write(line: &Layer, (one, w, h, scale): (f32, f32, f32, f32), text: &str, style: TextStyle) -> Result<()> {
        line.paint(one + w, h, scale, |p| {
            p.text(text, rect(Self::SOFT, 0.0, one, h), style);
            p.text(text, rect(Self::SOFT + one, 0.0, one, h), style);
        })
    }
    /// The same text in other colours. It goes on where it is.
    pub fn again(&self, text: &str, style: TextStyle) -> Result<()> {
        Self::write(&self.text, self.size, text, style)
    }
}

/// Let a strip of scrolled content fade out at the edges of its view instead of being cut off.
/// `scroller` moves the strips, `y` is the strip's place on it, `view` and `total` are heights.
pub fn soft_edges(gfx: &Gfx, strip: &Layer, scroller: &Visual, y: f32, view: f32, total: f32, soft: f32) -> Result<()> {
    let c = &gfx.compositor;
    let g = c.CreateLinearGradientBrush()?;
    g.SetMappingMode(CompositionMappingMode::Absolute)?;
    g.SetStartPoint(v2(0.0, 0.0))?;
    g.SetEndPoint(v2(0.0, view))?;
    let expr = |e: String| -> Result<ExpressionAnimation> {
        let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
        e.SetReferenceParameter(h!("s"), scroller)?;
        Ok(e)
    };
    // Nothing fades at an end that has been reached.
    let top = format!("Clamp(-s.Offset.Y, 0, {soft}) / {view}");
    let bottom = format!("1 - Clamp({total} - {view} + s.Offset.Y, 0, {soft}) / {view}");
    for (a, at) in [(0.0, None), (1.0, Some(top)), (1.0, Some(bottom)), (0.0, None)] {
        let last = g.ColorStops()?.Size()? == 3;
        let s = c.CreateColorGradientStopWithOffsetAndColor(last as u8 as f32, ui_color(Color::WHITE.alpha(a)))?;
        if let Some(e) = at {
            s.StartAnimation(h!("Offset"), &expr(e)?)?;
        }
        g.ColorStops()?.Append(&s)?;
    }
    g.StartAnimation(h!("Offset"), &expr(format!("Vector2(0, -s.Offset.Y - {y})"))?)?;
    let b = c.CreateMaskBrush()?;
    b.SetSource(strip.brush())?;
    b.SetMask(&g)?;
    strip.visual.SetBrush(&b)
}

/// The blinking line in a text field.
pub struct Caret {
    pub visual: SpriteVisual,
}
impl Caret {
    pub fn new(gfx: &Gfx, col: Color) -> Result<Caret> {
        let visual = gfx.compositor.CreateSpriteVisual()?;
        visual.SetBrush(&gfx.compositor.CreateColorBrushWithColor(ui_color(col))?)?;
        Ok(Caret { visual })
    }
    /// Every move starts the blink over, so it is always visible while typing.
    pub fn place(&self, r: Rect) -> Result<()> {
        self.visual.SetOffset(v3(r.x.round(), r.y.round()))?;
        self.visual.SetSize(v2(r.w.max(1.0).round(), r.h.round()))?;
        let c = self.visual.Compositor()?;
        let a = c.CreateScalarKeyFrameAnimation()?;
        let step = c.CreateStepEasingFunctionWithStepCount(1)?;
        a.InsertKeyFrame(0.0, 1.0)?;
        a.InsertKeyFrameWithEasingFunction(0.5, 0.0, &step)?;
        a.InsertKeyFrameWithEasingFunction(1.0, 1.0, &step)?;
        a.SetDuration(span(Duration::from_millis(1060)))?;
        a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        self.visual.StartAnimation(h!("Opacity"), &a)
    }
}

/// How far the pointer reaches: icons near it grow. One per bar.
pub struct Lens {
    pub props: CompositionPropertySet,
}
impl Lens {
    pub fn new(gfx: &Gfx) -> Result<Lens> {
        let props = gfx.compositor.CreatePropertySet()?;
        props.InsertScalar(h!("x"), 0.0)?;
        props.InsertScalar(h!("k"), 0.0)?;
        Ok(Lens { props })
    }
    /// Let a visual centred at `x` (in the lens' coordinates) grow up to `max` times.
    pub fn attach(&self, v: &Visual, reach: f32, max: f32) -> Result<()> {
        let c = v.Compositor()?;
        let near = "Max(0, 1 - Abs(this.Target.Offset.X + this.Target.Size.X / 2 - l.x) / r)";
        let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3(1 + l.k * m * {near} * {near} * (3 - 2 * {near}), 1 + l.k * m * {near} * {near} * (3 - 2 * {near}), 1)")))?;
        e.SetReferenceParameter(h!("l"), &self.props)?;
        e.SetScalarParameter(h!("r"), reach)?;
        e.SetScalarParameter(h!("m"), max - 1.0)?;
        v.StartAnimation(h!("Scale"), &e)
    }
    pub fn follow(&self, x: f32) -> Result<()> {
        self.props.InsertScalar(h!("x"), x)
    }
    /// 1 while the pointer is over the bar, 0 otherwise.
    pub fn strength(&self, k: f32, time: Duration) -> Result<()> {
        let c = self.props.Compositor()?;
        let a = c.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrame(1.0, k)?;
        a.SetDuration(span(time.max(Duration::from_millis(1))))?;
        self.props.StartAnimation(h!("k"), &a)
    }
}
