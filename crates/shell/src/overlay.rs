//! One screen: its two windows, the islands and whatever is open above them.
use crate::clips::Flight;
use crate::jobs::{self, Ask, Look, Scenery, Seen};
use crate::layout;
use crate::live::{self, Live};
use crate::state::*;
use crate::surface::{px, Curve, Cx, Place, Rim, Surface, View};
use crate::ui::{Ctx, Spot};
use crate::views;
use crate::win;
use smooth_compose::parts::{Frame, Lens};
use smooth_compose::play::{Away, Carrier, Held, Touch};
use smooth_compose::{Backdrop, Bitmap, Gfx, GlassStyle, Layer, Thumbs};
use smooth_core::color::Palette;
use smooth_core::config::{Edge, Island};
use smooth_core::optics;
use smooth_core::{rect, Rect};
use smooth_motion::Motion;
use smooth_platform::image::Pixels;
use smooth_platform::taskbar::Strip;
use smooth_platform::util::Monitor;
use smooth_platform::wins::Landing;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;

/// Something open on a screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    pub what: What,
    pub monitor: isize,
    /// What it belongs to: an island, a button, the point of a click.
    pub from: Rect,
}

/// A window taken from the bar by its picture, on its way to another place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cargo {
    pub win: isize,
    /// The pointer, on the desktop, and where on the picture it holds it, in units of the interface.
    pub at: (i32, i32),
    pub grip: (f32, f32),
    /// The part of the desktop where letting go puts it back.
    pub home: Rect,
    /// Where it goes when it is let go now, if anywhere.
    pub to: Option<Landing>,
}

/// Which island a panel grows out of, if it does.
pub fn grows_from(st: &State, w: &What) -> Option<Island> {
    if st.cfg.bar.floating_panels {
        None
    } else {
        panel_owner(w)
    }
}

/// The island that normally expands, even when the panel is set to float.
pub fn panel_owner(w: &What) -> Option<Island> {
    match w {
        What::Home | What::Start | What::Code | What::Clips | What::Shot | What::Update => Some(Island::Pill),
        What::Quick(_) => Some(Island::Status),
        _ => None,
    }
}
pub fn in_the_middle(w: &What) -> bool {
    matches!(w, What::Settings(_) | What::Welcome(_) | What::Switcher)
}

/// How much of the bar a screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Here,
    /// Only the pill, because it has something to say.
    Pill,
    /// Put away by hand: only the button that brings it back.
    Corner,
    /// That button, and the pill because it has something to say.
    CornerPill,
    /// Nothing of it, but there is a panel in the middle of the screen.
    Panel,
    /// Nothing at all, and the window is gone too.
    Gone,
}

/// What decides about that.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scene {
    /// The bar is not wanted right now.
    pub away: bool,
    /// Because it was put away by hand, and not for something that is full screen.
    pub tucked: bool,
    /// The pointer called it back.
    pub revealed: bool,
    /// Something belonging to the bar is open.
    pub used: bool,
    pub middle: bool,
    pub news: bool,
}
impl Side {
    pub fn of(s: Scene) -> Side {
        match s {
            _ if !s.away || s.revealed || s.used => Side::Here,
            _ if s.tucked => {
                if s.news {
                    Side::CornerPill
                } else {
                    Side::Corner
                }
            }
            _ if s.news => Side::Pill,
            _ if s.middle => Side::Panel,
            _ => Side::Gone,
        }
    }
    pub fn shows(self, i: Island) -> bool {
        match self {
            Side::Here => true,
            Side::Pill => i == Island::Pill,
            Side::Corner => i == Island::Tuck,
            Side::CornerPill => matches!(i, Island::Pill | Island::Tuck),
            Side::Panel | Side::Gone => false,
        }
    }
}

#[derive(Default, Clone)]
pub struct Shown {
    pub panel: Option<Panel>,
    pub menu: Option<Panel>,
    pub tip: Option<Panel>,
    /// The colour preview outlives hover and the bar itself.
    pub picker: Option<Panel>,
    /// An island under the pointer while it is being dragged, and the pointer's place.
    pub held: Option<(Island, f32)>,
    pub cargo: Option<Cargo>,
}

/// The two places to look at from time to time: where the bar is, all along the edge, and where a panel is open.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Bar,
    Panel,
}
/// The layers of a screen, from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Menu,
    Sheet,
    Pop,
    Bar(Island),
}

pub struct Overlay {
    pub m: Monitor,
    pub scale: f32,
    pub ctx: Ctx,
    pub show: isize,
    pub input: isize,
    pub input_bounds: (i32, i32, i32, i32),
    gfx: Rc<Gfx>,
    _target: DesktopWindowTarget,
    /// The islands, and what opens above them.
    bars: ContainerVisual,
    panels: ContainerVisual,
    touch: Touch,
    style: GlassStyle,
    /// The desktop picture. None without transparency.
    scenery: Option<Rc<View>>,
    /// The glass is to show the desktop picture and nothing else.
    still: bool,
    /// Where the windows on this screen are, in its pixels.
    windows: Vec<Rect>,
    /// How the glass shows what is behind it.
    eye: jobs::Lens,
    pub asks: Vec<Ask>,
    pub soften: Option<jobs::Soften>,
    /// Scenes are being blurred anew.
    softening: bool,
    /// Until when somebody is likely to go on moving the slider of the blur or the tint.
    tuning: Option<Instant>,
    /// What was behind the glass at the last look.
    live: Gaze,
    /// The same for the strip the bar is in, all along the screen. A panel does not keep the bar from being looked at.
    strip_live: Gaze,
    /// Who shows what is behind the edge of the glass as it moves, what was asked for last, and what came of it for each piece.
    follower: Option<Live>,
    asked_for: Option<live::Scene>,
    fluid: Vec<(Slot, Fluid)>,
    /// The last that it saw behind the whole of each piece, where the glass was, and the number of that.
    glimpses: Vec<(Slot, u64, Scenery)>,
    /// The picture of the desktop, and the same with its icons, as far as they have been seen.
    desk: Option<(Arc<Pixels>, Arc<Pixels>)>,
    /// When to look at the desktop next, what was seen of it before glass came to lie there, and whether that is being worked on.
    learn_at: Option<Instant>,
    bare: Vec<jobs::Bare>,
    learning: bool,
    pub learn: Option<jobs::Learn>,
    /// Where to look next, and for which of the two an answer is still to come. Never both at once: the end of one look would
    /// bring our windows back into the picture of the other.
    pub look: Option<Look>,
    looking: Option<Part>,
    /// How long the last look took. They keep the whole desktop waiting, so there have to be long pauses between them.
    took: Duration,
    /// Windows come, go or move, so look quickly until then.
    busy: Option<Instant>,
    /// Windows does not let us look past our own glass.
    blind: bool,
    /// Where the settings have been put, and whether they are being held.
    sheet_at: Option<(f32, f32)>,
    held_sheet: bool,
    /// There has been a look since they were taken hold of.
    fresh: bool,
    lens: Lens,
    thumbs: Thumbs,
    thumbs_at: Option<Instant>,
    thumbs_for: Vec<(isize, Rect)>,
    strip: Option<Strip>,
    strip_at: Option<Instant>,
    pub bar: Vec<(Island, Surface)>,
    /// What takes each of them over the edge and back.
    carriers: Vec<(Island, Carrier)>,
    pop: Option<Surface>,
    sheet: Option<Surface>,
    menu: Option<Surface>,
    tip: Option<Surface>,
    /// The picture under the pointer, and the outline and the shade of the place the window goes to.
    cargo: Option<Surface>,
    target: Option<[Frame; 2]>,
    leaving: Vec<(Surface, Option<Carrier>)>,
    /// Drag previews fading out after a drop, and when to remove them.
    fading_drags: Vec<(ContainerVisual, Instant)>,
    /// Only one screenshot can own the pill. Fading clipboard drags are independent.
    shot_flight: Option<ContainerVisual>,
    /// What is being dragged out of the stash.
    held: Option<Held>,
    region: Vec<(i32, i32, i32, i32, i32)>,
    pub side: Side,
    /// The pill is out without the others, so it takes the middle of the screen.
    alone: bool,
    /// What was out of sight goes to its new place unseen.
    unseen: bool,
    /// Something is full screen here, and the edge belongs to it.
    kept_off: bool,
    hide_at: Option<Instant>,
    /// When the last of what has stepped aside is out of sight.
    clear_at: Option<Instant>,
}

impl Overlay {
    pub fn new(gfx: &Rc<Gfx>, st: &State, m: &Monitor) -> Result<Overlay> {
        let (show, input) = win::pair(m.x, m.y, m.w, m.h)?;
        Self::inside(gfx, st, m, show, input).inspect_err(|_| {
            win::destroy(input);
            win::destroy(show);
        })
    }
    fn inside(gfx: &Rc<Gfx>, st: &State, m: &Monitor, show: isize, input: isize) -> Result<Overlay> {
        let scale = m.scale * st.cfg.general.size.factor();
        let c = &gfx.compositor;
        // Not the topmost layer: live pictures of windows go above it.
        let target = unsafe { c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(smooth_platform::util::hwnd(show), false)? };
        let root = c.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let (bars, panels) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?);
        let glow = st.pal.accent;
        let touch = Touch::new(gfx, (620.0 * scale, 150.0 * scale), glow.alpha(0.55))?;
        root.Children()?.InsertAtTop(&touch.visual)?;
        root.Children()?.InsertAtTop(&bars)?;
        root.Children()?.InsertAtTop(&panels)?;
        let o = Overlay {
            ctx: Ctx { apps: 0, monitor: m.id, w: m.w as f32 / scale, h: m.h as f32 / scale },
            m: m.clone(),
            scale,
            show,
            input,
            input_bounds: (0, 0, 1, 1),
            gfx: gfx.clone(),
            _target: target,
            bars,
            panels,
            touch,
            style: GlassStyle::new(gfx, Backdrop::Solid, scale, Self::shadow(st))?,
            scenery: None,
            still: false,
            windows: vec![],
            eye: jobs::Lens::new(st, scale),
            asks: vec![],
            soften: None,
            softening: false,
            tuning: None,
            live: Gaze::default(),
            strip_live: Gaze::default(),
            follower: None,
            asked_for: None,
            fluid: vec![],
            glimpses: vec![],
            desk: None,
            learn_at: None,
            bare: vec![],
            learning: false,
            learn: None,
            look: None,
            looking: None,
            took: Duration::ZERO,
            busy: None,
            blind: false,
            sheet_at: None,
            held_sheet: false,
            fresh: false,
            lens: Lens::new(gfx)?,
            thumbs: Thumbs::new(show),
            thumbs_at: None,
            thumbs_for: vec![],
            strip: None,
            strip_at: None,
            bar: vec![],
            carriers: vec![],
            pop: None,
            sheet: None,
            menu: None,
            tip: None,
            cargo: None,
            target: None,
            leaving: vec![],
            fading_drags: vec![],
            shot_flight: None,
            held: None,
            region: vec![],
            side: Side::Here,
            alone: false,
            unseen: false,
            kept_off: false,
            hide_at: None,
            clear_at: None,
        };
        win::visible(show, true);
        win::visible(input, true);
        Ok(o)
    }
    fn shadow(st: &State) -> f32 {
        if st.pal.dark {
            1.0
        } else {
            0.7
        }
    }
    /// Pixels of the window as units of the interface.
    pub fn point(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.scale, y as f32 / self.scale)
    }
    /// Pixels of the desktop as units of the interface on this screen.
    pub fn desktop_point(&self, sx: i32, sy: i32) -> (f32, f32) {
        self.point(sx - self.m.x, sy - self.m.y)
    }

    fn eye(st: &State, scale: f32, backdrop: Backdrop) -> jobs::Lens {
        let eye = jobs::Lens::new(st, scale);
        if backdrop == Backdrop::Frost {
            eye.frosted(scale)
        } else {
            eye
        }
    }
    /// The glass shows what Windows blurs behind it.
    pub fn frost(&self) -> bool {
        self.style.backdrop == Backdrop::Frost
    }

    fn sight(&self) -> Sight {
        Sight { wall: self.scenery.clone(), live: self.live.view.clone(), strip: self.strip_live.view.clone(), still: self.still, eye: self.eye }
    }
    /// `sharp`: the desktop picture. `still`: show that and nothing else in the glass.
    pub fn restyle(&mut self, st: &State, motion: Motion, solid: bool, still: bool, sharp: Option<&Arc<Pixels>>) -> Result<()> {
        // Best is what Windows blurs itself: it moves with every frame, and nobody has to take pictures of the screen for it.
        let backdrop = match () {
            _ if solid => Backdrop::Solid,
            _ if !still && st.cfg.look.live && smooth_platform::util::win11() && self.gfx.refused() < 2 => Backdrop::Frost,
            _ => Backdrop::Clear,
        };
        (self.eye, self.still) = (Self::eye(st, self.scale, backdrop), still);
        let (lens, gfx) = (self.eye, self.gfx.clone());
        let all = rect(0.0, 0.0, self.m.w as f32, self.m.h as f32);
        // Blurring takes a while, so what is right already stays.
        let right = |v: &Rc<View>| v.scenery.blur == lens.blur && !v.soft.iter().any(|l| l.stale());
        if self.desk.as_ref().zip(sharp).is_none_or(|(d, p)| !Arc::ptr_eq(&d.0, p)) {
            self.desk = sharp.map(|p| (p.clone(), p.clone()));
            // Windows takes a moment to go over to another picture.
            (self.bare, self.learn_at) = (vec![], Some(Instant::now() + Duration::from_secs(3)));
        }
        let known = self.desk.as_ref().map(|d| d.1.clone()).filter(|_| backdrop == Backdrop::Frost);
        let sharp = known.as_ref().or(sharp);
        let was = self.scenery.take();
        self.scenery = sharp.filter(|_| !solid).and_then(|p| match was {
            Some(v) if right(&v) && Arc::ptr_eq(&v.scenery.px, p) => Some(v),
            _ => scene(&gfx, lens.scenery(p.clone(), all)).ok(),
        });
        // The other pictures show the right thing, but may be blurred in the old way.
        let again = |s: &mut Option<Rc<View>>| *s = s.take().and_then(|s| if right(&s) { Some(s) } else { scene(&gfx, lens.scenery(s.scenery.px.clone(), s.scenery.at)).ok() });
        again(&mut self.live.view);
        again(&mut self.strip_live.view);
        for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu, &mut self.tip, &mut self.cargo].into_iter().flatten()) {
            again(&mut s.curve.shot);
            again(&mut s.curve.kept);
        }
        self.style = GlassStyle::new(&self.gfx, backdrop, self.scale, Self::shadow(st))?;
        let sight = self.sight();
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu, &mut self.tip, &mut self.cargo].into_iter().flatten()) {
            (s.pal, s.better) = (sight.suit(&s.what, &s.curve, px(s.rect, self.scale), None), None);
            if backdrop != Backdrop::Clear {
                // What it had is gone, and has to be made anew should it be wanted again.
                (s.curve.lens, s.curve.shown, s.curve.asked) = (None, None, None);
            }
            s.curve.rim = None;
            s.redo(&cx, &self.style)?;
        }
        self.target = None;
        Ok(())
    }

    /// Another blur or tint, and nothing else. Nothing has to be painted for that, so it can follow a slider: the tint is a brush
    /// of the glass, and the scenes are blurred anew beside all this, as fast as that goes (`curves`).
    pub fn tune(&mut self, st: &State) {
        self.eye = Self::eye(st, self.scale, self.style.backdrop);
        for (_, _, there) in &mut self.glimpses {
            *there = self.eye.scenery(there.px.clone(), there.at);
        }
        self.tuning = Some(Instant::now() + Duration::from_millis(200));
        let pals = self.eye.pals;
        for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu, &mut self.tip, &mut self.cargo].into_iter().flatten()) {
            let new = pals[s.pal.dark as usize];
            (s.pal.tint, s.pal.cut) = (new.tint, new.cut);
            (s.judged, s.better) = (None, None);
            let _ = s.glass.tinge(&s.pal);
        }
    }
    /// Which scenes are not blurred as they should be. The desktop has to wait while others are to be seen.
    fn seek_softer(&mut self, tuning: bool) {
        if self.softening {
            return;
        }
        let glass = self.bar.iter().map(|b| &b.1).chain([&self.pop, &self.sheet, &self.menu, &self.tip, &self.cargo].into_iter().flatten());
        let wall = self.scenery.as_ref().filter(|_| self.still || !tuning);
        let all = wall.into_iter().chain(&self.live.view).chain(&self.strip_live.view).chain(glass.flat_map(|s| s.curve.shot.iter().chain(&s.curve.kept)));
        let mut views: Vec<_> = all.filter(|v| v.scenery.blur != self.eye.blur).map(|v| (v.id, v.scenery.px.clone(), v.scenery.at)).collect();
        views.sort_by_key(|v| v.0);
        views.dedup_by_key(|v| v.0);
        if !views.is_empty() {
            self.softening = true;
            self.soften = Some(jobs::Soften { monitor: self.m.id, lens: self.eye, views });
        }
    }
    pub fn softened(&mut self, new: Vec<(u64, Scenery)>) {
        self.softening = false;
        let new: Vec<_> = new.into_iter().filter_map(|(id, s)| Some((id, scene(&self.gfx, s).ok()?))).collect();
        let glass = self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu, &mut self.tip, &mut self.cargo].into_iter().flatten());
        let all = [&mut self.scenery, &mut self.live.view, &mut self.strip_live.view].into_iter().chain(glass.flat_map(|s| [&mut s.curve.shot, &mut s.curve.kept]));
        for v in all.flatten() {
            if let Some((_, n)) = new.iter().find(|n| n.0 == v.id) {
                *v = n.clone();
            }
        }
    }

    /// Keep maximised windows off the bar.
    pub fn reserve(&mut self, st: &State, on: bool) {
        if !on {
            self.strip = None;
            self.strip_at = None;
            return;
        }
        let height = (layout::STRIP * self.scale).round() as i32;
        self.strip.get_or_insert_with(|| Strip::new(self.show, win::STRIP)).set(&self.m, st.cfg.bar.edge == Edge::Top, height);
        self.strip_at = Some(Instant::now());
    }
    /// Re-apply the reserved strip if Explorer dropped it from this screen's work area.
    pub fn check_strip(&mut self, st: &State) {
        if self.strip.is_none() || self.strip_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let height = (layout::STRIP * self.scale).round() as i32;
        let top = st.cfg.bar.edge == Edge::Top;
        if smooth_platform::taskbar::work_area(self.m.id).is_some_and(|w| smooth_platform::taskbar::strip_uncovered(w, &self.m, top, height)) {
            self.reserve(st, true);
        }
    }
    /// The part of the monitor the bar needs, down to the edge: `left, top, right, bottom`.
    pub fn area(&self, st: &State) -> (i32, i32, i32, i32) {
        let (m, h) = (&self.m, ((layout::STRIP + 4.0 - layout::MARGIN) * self.scale).round() as i32);
        match st.cfg.bar.edge {
            Edge::Bottom => (m.x, m.y + m.h - h, m.x + m.w, m.y + m.h),
            Edge::Top => (m.x, m.y, m.x + m.w, m.y + h),
        }
    }
    pub fn forget_strip(&mut self) {
        self.strip = None;
        self.strip_at = None;
    }

    /// Bring everything on this screen in line with the state.
    pub fn refresh(&mut self, st: &State, motion: Motion, shown: &Shown, dirty: u32) -> Result<()> {
        let sh = self.gfx.shared.clone();
        let mine = |p: &Option<Panel>| p.clone().filter(|p| p.monitor == self.m.id);
        let (panel, menu, tip) = (mine(&shown.panel), mine(&shown.menu), mine(&shown.picker).or_else(|| mine(&shown.tip)));
        let grown = panel.as_ref().and_then(|p| Some((grows_from(st, &p.what)?, views::size(st, &sh, self.ctx, &p.what))));
        let mut places = layout::islands(st, &sh, &mut self.ctx, grown);
        // Adding a pin changes the width of the whole bar. Keep the switches under the pointer.
        if matches!(panel.as_ref().map(|p| &p.what), Some(What::Quick(Quick::Tray))) {
            let old = self.surface(Slot::Bar(Island::Status)).filter(|s| s.what == What::Quick(Quick::Tray));
            if let (Some(old), Some((_, new))) = (old, places.iter().find(|p| p.0 == Island::Status)) {
                let dx = old.rect.x - new.x;
                places.retain_mut(|(i, r)| {
                    r.x += dx;
                    *i == Island::Status || (r.x >= layout::MARGIN && r.right() <= self.ctx.w - layout::MARGIN)
                });
            }
        }
        if self.alone {
            if let Some(p) = places.iter_mut().find(|p| p.0 == Island::Pill) {
                p.1.x = ((self.ctx.w - p.1.w) / 2.0).round();
            }
        }
        if let Some((i, x)) = shown.held {
            if let Some(p) = places.iter_mut().find(|p| p.0 == i) {
                p.1.x = x - p.1.w / 2.0;
            }
        }
        // What a panel is going to cover can only be looked at before it is there.
        let shoot = self.shoot(self.side);
        let sight = self.sight();
        let bottom = st.cfg.bar.edge == Edge::Bottom;
        let edge = if bottom { (0.5, 1.0) } else { (0.5, 0.0) };
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let size = (self.m.w as f32, self.m.h as f32);
        let first = self.bar.is_empty();
        let unseen = std::mem::take(&mut self.unseen);

        let mut old = std::mem::take(&mut self.bar);
        for (i, r) in &places {
            let what = panel.as_ref().map(|p| &p.what).filter(|_| grown.is_some_and(|(owner, _)| owner == *i)).cloned().unwrap_or(What::Island(*i));
            match old.iter().position(|b| b.0 == *i) {
                Some(k) => {
                    let (_, mut s) = old.remove(k);
                    let held = shown.held.is_some_and(|h| h.0 == *i);
                    let opens = matches!(s.what, What::Island(_)) && !matches!(what, What::Island(_));
                    let closes = !matches!(s.what, What::Island(_)) && matches!(what, What::Island(_));
                    // Growing swings a little, going back hardly.
                    let spring = match panel {
                        _ if held || unseen => None,
                        _ if opens || closes => motion.island(opens),
                        None if r.w <= s.rect.w && r.h <= s.rect.h => motion.retreat(),
                        _ => motion.panel(),
                    };
                    if opens {
                        s.curve.shot = shoot.at(*r, false).and_then(|p| scene(&self.gfx, p).ok());
                    } else if matches!(what, What::Island(_)) {
                        s.curve.shot = None;
                    }
                    // A page of another size may reach beyond what was seen before it opened.
                    if !opens && !matches!(what, What::Island(_)) && !sight.knows(&what, &s.curve, px(*r, self.scale)) {
                        s.curve.shot = shoot.at(*r, false).and_then(|p| scene(&self.gfx, p).ok());
                    }
                    if opens || (s.what != what && matches!(what, What::Island(_))) {
                        s.pal = sight.suit(&what, &s.curve, px(*r, self.scale), Some(&s.pal));
                        s.glass.style(&self.style, &s.pal)?;
                        (s.judged, s.better) = (None, None);
                    }
                    s.update(&cx, &what, *r, dirty, spring)?;
                    if opens || closes {
                        s.glass.give(motion.give(opens), spring)?;
                    }
                    if opens || held {
                        s.glass.lift(0.0, motion.feedback())?;
                        // Panels lie above the other islands.
                        if let Some((_, c)) = self.carriers.iter().find(|c| c.0 == *i) {
                            self.bars.Children()?.Remove(&c.visual)?;
                            self.bars.Children()?.InsertAtTop(&c.visual)?;
                        }
                    }
                    if *i == Island::Apps {
                        s.page.turn(&cx, panel.as_ref().is_some_and(|p| p.what == What::Start))?;
                    }
                    self.bar.push((*i, s));
                }
                None => {
                    let pal = sight.suit(&what, &Curve::default(), px(*r, self.scale), None);
                    let s = Surface::new(&cx.on(pal), &self.style, size, &what, *r, edge)?;
                    let c = Carrier::new(&self.gfx, &s.glass)?;
                    self.bars.Children()?.InsertAtTop(&c.visual)?;
                    if first || !self.side.shows(*i) {
                        c.stow()?;
                        s.glass.show()?;
                    } else {
                        s.glass.pop_in(px(*r, self.scale).center_point(), motion.popover())?;
                    }
                    self.carriers.push((*i, c));
                    self.bar.push((*i, s));
                }
            }
        }
        for (i, s) in old {
            s.glass.pop_out(motion.popover())?;
            let c = self.carriers.iter().position(|c| c.0 == i).map(|k| self.carriers.remove(k).1);
            self.leaving.push((s, c));
        }

        if first {
            self.carry(st, motion, None, |i| self.side.shows(i).then_some(true));
        }
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };

        // What floats: at most one popover, one sheet, one menu, one tooltip.
        let floating = |p: &Option<Panel>, sheet: bool| p.clone().filter(|p| grown.is_none() && in_the_middle(&p.what) == sheet);
        let apps = places.iter().find(|i| i.0 == Island::Apps && st.cfg.bar.magnify).map(|i| i.1);
        let sheet_at = self.sheet_at;
        let rect_of = |p: &Panel| {
            let s = views::size(st, &sh, cx.ctx, &p.what);
            match &p.what {
                What::Settings(_) if sheet_at.is_some() => layout::within(cx.ctx, sheet_at.unwrap(), s),
                w if in_the_middle(w) => layout::middle(cx.ctx, s),
                What::Menu(_) => layout::at(st, cx.ctx, p.from.x, p.from.y, s),
                // Magnified apps reach above the bar.
                What::Tip(_) => layout::above(st, cx.ctx, p.from, s, if apps.is_some_and(|a| a.contains(p.from.cx(), p.from.cy())) { 19.0 } else { 9.0 }),
                w if st.cfg.bar.floating_panels && panel_owner(w).is_some() => layout::popover(st, cx.ctx, p.from, s),
                _ => layout::above(st, cx.ctx, p.from, s, 10.0),
            }
        };
        let slots = [(&mut self.pop, floating(&panel, false), edge), (&mut self.sheet, floating(&panel, true), (0.5, 0.5)), (&mut self.menu, menu, (0.0, 0.0)), (&mut self.tip, tip, edge)];
        // What the menu lies on.
        let mut lie: Vec<Rect> = places.iter().filter(|p| self.side.shows(p.0) || grown.is_some()).map(|p| p.1).collect();
        for (slot, want, anchor) in slots {
            let r = want.as_ref().map(rect_of);
            let on_glass = r.is_some_and(|r| lie.iter().any(|l| meet(*l, r)));
            let within = r.is_some_and(|r| lie.iter().any(|l| holds(l.inset(4.0, 4.0), r)));
            lie.extend(r);
            match (slot.as_mut(), want) {
                (Some(s), Some(p)) => {
                    let r = rect_of(&p);
                    let jump = matches!(p.what, What::Menu(_)) && s.what != p.what;
                    if !sight.knows(&p.what, &s.curve, px(r, self.scale)) {
                        s.curve.shot = shoot.at(r, (panel.is_some() || on_glass) && matches!(p.what, What::Menu(_) | What::Tip(_))).and_then(|p| scene(&self.gfx, p).ok());
                    }
                    // From one app to the next the pointer is waiting for the pictures.
                    let quick = s.what == p.what || matches!((&s.what, &p.what), (What::Windows(_), What::Windows(_)));
                    s.glass.lies(within)?;
                    s.update(&cx, &p.what, r, dirty, if jump { None } else { motion.follow().filter(|_| quick).or(motion.panel()) })?;
                }
                (None, Some(p)) => {
                    let r = rect_of(&p);
                    let shot = shoot.at(r, (panel.is_some() || on_glass) && matches!(p.what, What::Menu(_) | What::Tip(_))).and_then(|p| scene(&self.gfx, p).ok());
                    let curve = Curve { shot, ..Default::default() };
                    let pal = sight.suit(&p.what, &curve, px(r, self.scale), None);
                    let mut s = Surface::new(&cx.on(pal), &self.style, size, &p.what, r, anchor)?;
                    s.curve = curve;
                    s.glass.lies(within)?;
                    self.panels.Children()?.InsertAtTop(&s.glass.root)?;
                    let at = match &p.what {
                        What::Menu(_) => (p.from.x, p.from.y),
                        _ if anchor == (0.5, 0.5) => (r.cx(), r.cy()),
                        _ => (p.from.cx(), if bottom { r.bottom() } else { r.y }),
                    };
                    let time = if p.what == What::Switcher { motion.popover().mul_f32(0.6) } else { motion.popover() };
                    s.glass.pop_in((at.0 * self.scale, at.1 * self.scale), time)?;
                    *slot = Some(s);
                }
                (Some(_), None) => {
                    let s = slot.take().unwrap();
                    s.glass.pop_out(motion.popover().mul_f32(0.8))?;
                    self.leaving.push((s, None));
                }
                (None, None) => {}
            }
        }
        let bare = shoot.bare.take();
        if !bare.is_empty() {
            self.bare.extend(bare);
            // Panels that were gone before they came to rest leave theirs behind.
            self.bare.drain(..self.bare.len().saturating_sub(4));
            self.learn_at = Some(Instant::now());
        }
        self.haul(st, motion, shown.cargo.as_ref(), dirty)?;
        if self.cargo.is_none() {
            self.pictures(motion);
        }
        self.mask(st);
        Ok(())
    }

    /// Take note of where the windows are. Cheap enough for every look around.
    pub fn note_windows(&mut self, st: &State) {
        let (id, x, y) = (self.m.id, self.m.x as f32, self.m.y as f32);
        let windows: Vec<Rect> = st.wins.iter().filter(|w| !w.minimized).filter_map(|w| smooth_platform::wins::seen(w.hwnd, id)).map(|r| r.offset(-x, -y)).collect();
        if windows == self.windows {
            return;
        }
        let ours = [Some(self.strip_at_edge()), self.panel_at().map(|p| p.0)];
        let near = |all: &[Rect]| all.iter().filter(|w| ours.iter().flatten().any(|o| meet(**w, *o))).copied().collect::<Vec<_>>();
        let other = near(&windows) != near(&self.windows);
        self.windows = windows;
        self.learn_at = Some(Instant::now() + Duration::from_secs(1));
        if other {
            for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu].into_iter().flatten()) {
                s.curve.past = s.curve.shot.as_ref().map(|v| v.id);
            }
            self.stir(Instant::now());
        }
    }
    /// Something is happening with the windows: look at once, and quickly for as long as they may be gliding about.
    pub fn stir(&mut self, now: Instant) {
        self.busy = Some(now + Duration::from_millis(900));
        self.moved();
        self.blind = false;
        for g in [&mut self.live, &mut self.strip_live] {
            g.pause = SOON;
            g.again = true;
        }
    }
    /// What is behind the glass has changed where it is. Only `look_beside` has to know: it is the one that nobody asks to look
    /// from time to time.
    pub fn changed(&mut self, bar: bool, panel: bool) {
        self.strip_live.again |= bar;
        // A panel that grows out of the bar lies in its place there.
        self.live.again |= panel || bar && self.panel().is_some();
    }
    /// The strip along the edge where the bar is, in pixels, with what its glass bends into view.
    fn strip_at_edge(&self) -> Rect {
        let (w, h) = (self.m.w as f32, self.m.h as f32);
        let high = ((layout::STRIP + 70.0) * self.scale).ceil().min(h);
        let bottom = self.bar.iter().filter(|b| matches!(b.1.what, What::Island(_))).all(|b| b.1.rect.cy() * self.scale > h / 2.0);
        rect(0.0, if bottom { h - high } else { 0.0 }, w, high)
    }
    /// The panel that is open.
    fn panel(&self) -> Option<&Surface> {
        self.bar.iter().map(|b| &b.1).chain([&self.pop, &self.sheet].into_iter().flatten()).filter(|s| !matches!(s.what, What::Island(_))).last()
    }
    /// The same, in pixels, and how long it is still on its way there.
    fn panel_at(&self) -> Option<(Rect, Duration)> {
        self.panel().map(|s| (px(s.rect, self.scale), s.glass.left(Instant::now())))
    }
    /// Look past our glass: often while something happens there, then less and less, and more widely while a panel is being
    /// moved. Returns when to look again. Over the bare desktop the bar stops looking until something happens to the windows.
    fn look_behind(&mut self, now: Instant) -> Option<Instant> {
        const LONGEST: Duration = Duration::from_secs(2);
        if self.still || self.blind {
            (self.live, self.strip_live) = Default::default();
            return None;
        }
        let all = rect(0.0, 0.0, self.m.w as f32, self.m.h as f32);
        self.busy = self.busy.filter(|t| *t > now);
        let busy = self.busy.is_some();
        // A look hides our glass from the picture and brings it back, and for that the whole desktop is put together anew. It must
        // stay rare, on a slow computer most of all.
        let least = (self.took * 12).max(Duration::from_secs(1));
        let pause = |g: &Gaze| if busy { least } else { g.pause.max(least).min(LONGEST) };
        let covered = |at: Rect| self.windows.iter().any(|w| meet(*w, at));
        let mut wanted: Vec<(Part, Rect, Instant)> = vec![];
        match self.panel_at() {
            None => self.live = Gaze::default(),
            Some((r, left)) => {
                let r = r.inset(-40.0 * self.scale, -40.0 * self.scale);
                let (x, y) = (r.x.max(0.0).floor(), r.y.max(0.0).floor());
                let at = if self.held_sheet { all } else { rect(x, y, r.right().min(all.w).ceil() - x, r.bottom().min(all.h).ceil() - y) };
                let known = self.live.knows(at);
                // One wide look is enough for as long as it is held.
                if !(self.held_sheet && known && self.fresh) {
                    // The picture from before it opened serves until it has arrived.
                    let due = match self.live.when {
                        Some(t) if known && !self.held_sheet => t + pause(&self.live),
                        _ => now + if self.held_sheet { Duration::ZERO } else { left },
                    };
                    let done = known && !busy && !covered(at) && self.live.pause >= LONGEST;
                    if self.held_sheet || !done {
                        wanted.push((Part::Panel, at, due));
                    }
                }
            }
        }
        if Island::ALL.iter().any(|i| self.side.shows(*i)) {
            let at = self.strip_at_edge();
            let g = &self.strip_live;
            match g.when {
                Some(_) if g.knows(at) && !busy && !covered(at) && g.pause >= LONGEST => {}
                Some(t) if g.knows(at) => wanted.push((Part::Bar, at, t + pause(g))),
                _ => wanted.push((Part::Bar, at, now)),
            }
        }
        if self.looking.is_some() {
            return None;
        }
        let (part, at, due) = wanted.into_iter().min_by_key(|w| w.2)?;
        if due > now {
            return Some(due);
        }
        self.looking = Some(part);
        let lens = self.eye;
        let g = self.gaze(part);
        (g.when, g.again) = (Some(now), false);
        let last = g.view.as_ref().map(|l| l.scenery.clone());
        self.look = Some(Look { monitor: self.m.id, ours: [self.show, self.input], origin: (self.m.x, self.m.y), at, lens, last, beside: None });
        None
    }
    /// Windows blurs what is behind the glass by itself, and all that is left to find out is whether light or dark letters are easier
    /// to read there. What can be seen around the glass tells that well enough, so nothing has to be hidden for it and the desktop
    /// does not wait. Only after something has happened to the windows, and not often. Returns when to look.
    fn look_beside(&mut self, now: Instant) -> Option<Instant> {
        // Light glass is a grey slab as soon as something dark comes to lie there, so that has to be seen sooner.
        let light = |s: &Surface| s.glass.visible() && !s.pal.dark;
        let pause = Duration::from_secs(if self.panel().is_some_and(light) || self.bar.iter().any(|b| light(&b.1)) { 1 } else { 2 });
        if self.looking.is_some() {
            return None;
        }
        let all = rect(0.0, 0.0, self.m.w as f32, self.m.h as f32);
        let within = |r: Rect| {
            let (x, y) = (r.x.max(0.0).floor(), r.y.max(0.0).floor());
            rect(x, y, r.right().min(all.w).ceil() - x, r.bottom().min(all.h).ceil() - y)
        };
        let mut wanted: Vec<(Part, Rect, Instant)> = vec![];
        match self.panel_at() {
            None => self.live = Gaze::default(),
            // Before it opened there has been a look at the place itself.
            Some((r, left)) if self.live.again && !self.held_sheet => {
                let more = -80.0 * self.scale;
                wanted.push((Part::Panel, within(r.inset(more, more)), self.live.when.map_or(now, |t| t + pause).max(now + left)));
            }
            _ => {}
        }
        let g = &self.strip_live;
        if Island::ALL.iter().any(|i| self.side.shows(*i)) && (g.again || g.when.is_none()) {
            wanted.push((Part::Bar, self.strip_at_edge(), g.when.map_or(now, |t| t + pause)));
        }
        let (part, at, due) = wanted.into_iter().filter(|w| w.1.w >= 2.0 && w.1.h >= 2.0).min_by_key(|w| w.2)?;
        if due > now {
            return Some(due);
        }
        // With the shadow around it.
        let more = -14.0 * self.scale;
        let own = self.bar.iter().map(|b| &b.1).chain([&self.pop, &self.sheet, &self.menu, &self.tip].into_iter().flatten()).chain(self.leaving.iter().map(|l| &l.0));
        let own = own.map(|s| around(px(s.rect, self.scale), s.glass.shape(now).rect.offset(0.0, s.glass.rise(now))).inset(more, more)).collect();
        self.looking = Some(part);
        let lens = self.eye;
        let g = self.gaze(part);
        (g.when, g.again) = (Some(now), false);
        let last = g.view.as_ref().map(|l| l.scenery.clone());
        self.look = Some(Look { monitor: self.m.id, ours: [self.show, self.input], origin: (self.m.x, self.m.y), at, lens, last, beside: Some(own) });
        None
    }
    fn gaze(&mut self, p: Part) -> &mut Gaze {
        match p {
            Part::Panel => &mut self.live,
            Part::Bar => &mut self.strip_live,
        }
    }
    /// The answer.
    pub fn looked(&mut self, seen: Seen) {
        let Some(part) = self.looking.take() else { return };
        if part == Part::Panel {
            self.fresh = true;
        }
        self.blind = matches!(seen, Seen::Nothing);
        let (gfx, busy) = (self.gfx.clone(), self.busy.is_some());
        if let Some(t) = self.gaze(part).when {
            self.took = t.elapsed();
        }
        let g = self.gaze(part);
        g.pause = match seen {
            Seen::New(s) => {
                g.view = scene(&gfx, s).ok();
                SOON
            }
            _ if busy => SOON,
            _ => (g.pause * 2).max(SOON),
        };
    }
    /// See to it that the icons of the desktop are known, too: they are not in the picture it is made from, and an edge that is in
    /// front of the desktop would lose them as soon as the glass is carried away from where it opened. For that one look at the
    /// screen will do, once a panel has come to rest, with a hole where any glass or window is. What was seen before the glass came
    /// fills in the rest. Returns when to look.
    fn study(&mut self, now: Instant) -> Option<Instant> {
        let (wall, desk) = self.desk.clone().filter(|_| !self.learning && self.frost())?;
        let glass = || self.bar.iter().map(|b| &b.1).chain([&self.pop, &self.sheet, &self.menu, &self.tip].into_iter().flatten());
        let still = !self.held_sheet && self.cargo.is_none() && self.leaving.is_empty() && glass().all(|s| s.glass.left(now).is_zero() && !s.glass.rising(now));
        let own = if still {
            self.panel()?;
            let due = self.learn_at?;
            if due > now {
                return Some(due);
            }
            self.learn_at = None;
            Some((self.places(now), 24.0 * self.scale))
        } else if self.bare.is_empty() || !self.held_sheet {
            return self.learn_at.map(|t| t.max(now + SOON));
        } else {
            // It is being carried off already.
            None
        };
        self.learning = true;
        let size = (self.m.w as f32, self.m.h as f32);
        self.learn = Some(jobs::Learn { monitor: self.m.id, origin: (self.m.x, self.m.y), size, wall, desk, bare: self.bare.clone(), own, lens: self.eye });
        None
    }
    /// Where our glass is, with its shadow.
    fn places(&self, now: Instant) -> Vec<Rect> {
        let more = -40.0 * self.scale;
        let all = self.bar.iter().map(|b| &b.1).chain([&self.pop, &self.sheet, &self.menu, &self.tip, &self.cargo].into_iter().flatten()).chain(self.leaving.iter().map(|l| &l.0));
        all.map(|s| around(px(s.rect, self.scale), s.glass.shape(now).rect.offset(0.0, s.glass.rise(now))).inset(more, more)).collect()
    }
    pub fn learned(&mut self, new: jobs::Learned) {
        self.learning = false;
        if self.desk.as_ref().is_none_or(|d| !Arc::ptr_eq(&d.0, &new.wall)) {
            // There is another desktop picture by now.
            return;
        }
        // Glass that has set off meanwhile may be in the picture.
        let near = |own: &Vec<Rect>| self.places(Instant::now()).iter().all(|p| own.iter().any(|o| holds(o.inset(-1.0, -1.0), p.inset(20.0 * self.scale, 20.0 * self.scale))));
        if new.own.as_ref().is_some_and(|o| !near(o)) {
            self.learn_at = Some(Instant::now() + SOON);
            return;
        }
        self.bare.drain(..new.bare.min(self.bare.len()));
        let Some(s) = new.desk else { return };
        let px = s.px.clone();
        if let (true, Ok(v)) = (self.frost(), scene(&self.gfx, s)) {
            self.scenery = Some(v);
            self.desk = Some((new.wall, px));
        }
    }
    /// Ready to take pictures of the screen as it would be without our glass. `side`: which part of the bar is on it.
    fn shoot(&self, side: Side) -> Shoot {
        let (now, sight) = (Instant::now(), self.sight());
        let bar = self.bar.iter().filter(|b| side.shows(b.0) || !matches!(b.1.what, What::Island(_))).map(|b| &b.1);
        let rest = [&self.pop, &self.sheet, &self.menu, &self.tip].into_iter().flatten().chain(self.leaving.iter().map(|l| &l.0));
        let own = bar.chain(rest).map(|s| {
            let at = px(s.rect, self.scale);
            // It may still be growing or shrinking.
            let hole = around(at, s.glass.shape(now).rect.offset(0.0, s.glass.rise(now)));
            (hole, sight.known(&s.what, &s.curve, at).map(|v| v.scenery.clone()))
        });
        let mut own: Vec<_> = own.collect();
        // What only the desktop picture is known for comes first, so that the others can improve on it.
        own.sort_by_key(|o| o.1.is_some());
        Shoot {
            m: (self.m.x, self.m.y, self.m.w, self.m.h),
            k: self.scale,
            wall: self.scenery.as_ref().map(|s| s.scenery.clone()),
            still: self.still,
            lens: self.eye,
            own,
            frost: self.frost(),
            bare: RefCell::default(),
        }
    }
    /// The bar is about to come back: see now what it will be in front of, before it is there.
    fn foresee(&mut self, st: &State, motion: Motion, was: Side) {
        if self.still || self.scenery.is_none() {
            return;
        }
        // Some of it may still be on its way out.
        let there = if self.clear_at.is_some_and(|t| t > Instant::now()) { Side::Here } else { was };
        let less = if self.frost() { 8 } else { 2 };
        let Some(s) = self.shoot(there).take(self.strip_at_edge(), true, less).and_then(|p| scene(&self.gfx, p).ok()) else { return };
        self.strip_live = Gaze { view: Some(s), when: Some(Instant::now()), pause: SOON, again: false };
        let sight = self.sight();
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        for (_, s) in self.bar.iter_mut().filter(|b| !was.shows(b.0) && matches!(b.1.what, What::Island(_))) {
            s.better = Some(sight.suit(&s.what, &s.curve, px(s.rect, self.scale), Some(&s.pal))).filter(|p| *p != s.pal);
            let _ = s.recolour(&cx, &self.style, Duration::ZERO);
            // Nobody sees it yet, so nothing has to fade.
            (s.curve.lens, s.curve.shown, s.curve.asked) = (None, None, None);
        }
    }

    /// Take hold of the settings, or let go of them.
    pub fn grip(&mut self, on: bool) {
        self.held_sheet = on;
        // Where it was there is something to be seen again.
        self.learn_at = self.learn_at.or(Some(Instant::now() + SOON));
        if on {
            // Something may have changed behind them since the last look.
            self.fresh = false;
        }
    }
    pub fn carry_sheet(&mut self, st: &State, motion: Motion, to: (f32, f32)) -> Result<()> {
        let Some(s) = self.sheet.as_mut() else { return Ok(()) };
        let r = layout::within(self.ctx, to, (s.rect.w, s.rect.h));
        self.sheet_at = Some((r.x, r.y));
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        s.carry(&cx, r)
    }

    /// See to it that every piece of glass shows what is behind it, and ask for the edges that are not right. While the
    /// glass moves they are asked for one after the other, as fast as they come.
    fn curves(&mut self, now: Instant) -> Option<Instant> {
        const FRAME: Duration = Duration::from_millis(16);
        self.scenery.as_ref()?;
        let mut next = if self.frost() { self.look_beside(now) } else { self.look_behind(now) };
        if let Some(t) = self.study(now) {
            next = Some(next.map_or(t, |n| n.min(t)));
        }
        self.tuning = self.tuning.filter(|t| *t > now);
        let tuning = self.tuning.is_some();
        if let Some(t) = self.tuning {
            next = Some(next.map_or(t, |n| n.min(t)));
        }
        self.seek_softer(tuning);
        let (sight, frost) = (self.sight(), self.frost());
        let floating = [(Slot::Pop, &mut self.pop), (Slot::Sheet, &mut self.sheet), (Slot::Menu, &mut self.menu), (Slot::Menu, &mut self.tip), (Slot::Menu, &mut self.cargo)];
        for (slot, s) in self.bar.iter_mut().map(|(i, s)| (Slot::Bar(*i), s)).chain(floating.into_iter().filter_map(|(slot, s)| Some((slot, s.as_mut()?)))) {
            let at = px(s.rect, self.scale);
            let held = self.held_sheet && matches!(s.what, What::Settings(_));
            // Raised towards the pointer it sees other things than lying down, so that counts as moving too.
            let moving = held || !s.glass.left(now).is_zero() || s.glass.rising(now);
            s.curve.kept = sight.looked(&s.what, at).cloned().or(s.curve.kept.take()).filter(|_| sight.looks(&s.what));
            let Some(from) = sight.behind(&s.what, &s.curve, at).cloned() else { continue };
            // While it turns, nothing may come in between, or the rest of the way would be a jump.
            let turning = s.turned.map(|t| t + SHIFT).filter(|t| *t > now);
            if let Some(t) = turning {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
            // What is seen of it all the time is the best to go by. Where windows have gone, the desktop is, until there has been a look.
            let quick = match self.fluid.iter().find(|f| f.0 == slot).map(|f| &f.1) {
                Some(Fluid::On { .. }) => self.glimpses.iter().find(|g| g.0 == slot).map(|g| (g.1, &g.2, g.2.at)),
                Some(Fluid::Nothing(id)) if from.id < *id => self.scenery.as_ref().map(|v| (v.id, &v.scenery, at)),
                _ => None,
            };
            // Once it lies still, for it may only pass by there. While it is held, it is known at any time what it passes by.
            let steady = !moving || held && quick.is_some() && s.glass.left(now).is_zero();
            let (id, there, place) = quick.unwrap_or((from.id, &from.scenery, at));
            if steady && !tuning && turning.is_none() && s.judged != Some((id, place)) {
                let new = self.eye.suit(there, place, Some(&s.pal));
                match s.mood.wait(now, &s.pal, &new, jobs::lights(there, place), quick.is_some()) {
                    // Not yet. Then it is judged again by what is there by that time.
                    Some(t) => next = Some(next.map_or(t, |n| n.min(t))),
                    None => {
                        s.judged = Some((id, place));
                        s.better = Some(new).filter(|p| *p != s.pal);
                    }
                }
            }
            if let Some(t) = s.next_ink() {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
            if frost {
                if curved(&s.what) {
                    let fluid = self.fluid.iter().find(|f| f.0 == slot).map(|f| &f.1);
                    let near = self.windows.iter().any(|w| meet(*w, at.inset(-40.0 * self.scale, -40.0 * self.scale)));
                    // What was there before the glass came, until something moves. Otherwise the desktop, where nothing else is.
                    let shot = s.curve.shot.as_ref().filter(|v| s.curve.past != Some(v.id) && holds(v.scenery.at, at));
                    let wall = self.scenery.as_ref().filter(|_| fluid.map_or(!near, |f| matches!(f, Fluid::Nothing(_))));
                    let on = matches!(fluid, Some(Fluid::On { .. }));
                    let from = shot.or(wall).filter(|_| !on).cloned();
                    let done = Self::edge(s, from.as_ref(), on, self.scale, held || tuning);
                    if let Some(a) = done.1 {
                        self.asks.push(a);
                    }
                    // The moving pictures go once there is something better below them.
                    if done.0 && s.curve.moving.is_some() && fluid.is_some() && !on {
                        s.curve.moving = None;
                        let _ = s.glass.ring(None, TURN);
                    }
                    if crate::fuse::trial() && !held {
                        // Not what is behind it, but where it is and what its edge shows: so that a test can say what it has seen.
                        let kind = match () {
                            _ if s.curve.moving.is_some() => "moving",
                            _ if s.curve.shown.is_some() => "still",
                            _ => "light",
                        };
                        let to = s.glass.target();
                        let r = to.rect.offset(self.m.x as f32, self.m.y as f32 + s.glass.risen());
                        let text = format!("edge of {slot:?}: {kind}, {:.0}x{:.0} at {:.0},{:.0}, radius {:.0}, {}", r.w, r.h, r.x, r.y, to.radius, if s.pal.dark { "dark" } else { "light" });
                        if s.curve.said.as_ref() != Some(&text) {
                            crate::pace::note("glass.log", &text);
                            s.curve.said = Some(text);
                        }
                    }
                }
                continue;
            }
            let dark = s.pal.dark;
            let id = from.id * 2 + dark as u64;
            let turns = |old: Option<u64>| old.is_some_and(|o| (o ^ id) & 1 == 1);
            if turning.is_some() && !moving && !turns(s.curve.lens) && !turns(s.curve.shown.map(|b| b.1)) {
                continue;
            }
            if s.curve.lens != Some(id) {
                let time = if s.curve.lens.is_none() || tuning {
                    Duration::ZERO
                } else if turns(s.curve.lens) {
                    SHIFT
                } else {
                    TURN
                };
                if s.glass.lens(from.soft[dark as usize].brush(), from.scenery.at, time).is_ok() {
                    s.curve.lens = Some(id);
                }
            }
            if !curved(&s.what) {
                continue;
            }
            let pal = s.pal;
            let ask = |glass: Rect, radius: f32, quick: bool| Ask { number: number(), glass, radius, scale: self.scale, quick, pal, behind: from.scenery.clone(), frost: false };
            // Where it will be when the answer is there.
            let mut shape = if moving { s.glass.shape(now + FRAME) } else { s.glass.target() };
            shape.rect = shape.rect.offset(0.0, s.glass.rise(if moving { now + FRAME } else { now }));
            let quick = moving || tuning;
            let tint = (pal.tint.0.a.to_bits(), pal.cut);
            let want = (shape.rect, id, quick, tint);
            let turned = turns(s.curve.shown.map(|b| b.1));
            if s.curve.shown.is_none() || turned {
                // It must not appear without one, nor turn light or dark later than the rest, so this time we wait. In a hurry
                // it takes only a moment.
                let p = ask(shape.rect, shape.radius, true).paint();
                s.curve.asked = None;
                if s.glass.bend((p.w, p.h), &p.bgra, bent_part(&p, self.scale, true), 2.0, if turned { SHIFT } else { Duration::ZERO }).is_ok() {
                    s.curve.shown = Some((shape.rect, id, true, tint));
                }
            }
            if s.curve.asked.is_some() {
                continue;
            }
            if s.curve.shown == Some(want) {
                if moving && !held {
                    next = Some(next.map_or(now + FRAME, |n| n.min(now + FRAME)));
                }
                continue;
            }
            let a = ask(shape.rect, shape.radius, quick);
            s.curve.asked = Some((a.number, want));
            self.asks.push(a);
        }
        next
    }
    /// Windows on this screen may be moving.
    pub fn moved(&self) {
        if let Some(l) = &self.follower {
            l.moved();
        }
    }
    /// Paint what the edge does to `from`, for glass in which Windows shows the rest. Without that there is only light in it. Returns
    /// whether it is as it should be, and what is to be worked out for that. `on`: moving pictures cover it.
    fn edge(s: &mut Surface, from: Option<&Rc<View>>, on: bool, scale: f32, held: bool) -> (bool, Option<Ask>) {
        let to = s.glass.target();
        let radius = to.radius.min(to.rect.w / 2.0).min(to.rect.h / 2.0);
        let bent = s.curve.shown.is_some();
        if from.is_none() && !on {
            // What was behind it once is not there any more.
            (s.curve.shown, s.curve.asked) = (None, None);
        }
        // The corners and the sides of a picture stay as wide as they are while the glass moves and grows, so one for the place it is
        // going to serves all the way.
        if s.curve.shown.is_none() && (from.is_none() || s.curve.rim.is_none()) {
            let (w, h) = (to.rect.w / scale, to.rect.h / scale);
            let kind = Rim { wide: (s.pal.cut.bevel(w, h) * scale).round() as u32, radius: radius.round() as u32, dark: s.pal.dark, cut: s.pal.cut };
            let first = !bent && s.curve.rim.is_none();
            if (bent || s.curve.rim != Some(kind)) && !Self::light(s, kind, scale, if first { Duration::ZERO } else { TURN }) {
                return (true, None);
            }
        }
        let Some(from) = from else { return (true, None) };
        let at = to.rect.offset(0.0, s.glass.risen());
        let pal = s.coming();
        let want = (at, from.id * 2 + pal.dark as u64, held, (pal.tint.0.a.to_bits(), pal.cut));
        if s.curve.shown == Some(want) || s.curve.ready.as_ref().is_some_and(|r| r.1 == want) {
            return (true, None);
        }
        if s.curve.asked.is_some() {
            return (false, None);
        }
        let a = Ask { number: number(), glass: at, radius, scale, quick: held, pal, behind: from.scenery.clone(), frost: true };
        s.curve.asked = Some((a.number, want));
        (false, Some(a))
    }
    fn light(s: &mut Surface, kind: Rim, scale: f32, time: Duration) -> bool {
        let r = s.glass.target().rect;
        let keep = kind.wide.max(kind.radius) as f32 + 2.0;
        let (w, h) = ((keep * 2.0 + 4.0).min(r.w) as usize, (keep * 2.0 + 4.0).min(r.h) as usize);
        if w == 0 || h == 0 {
            return false;
        }
        let p = optics::rim(w, h, kind.radius as f32, kind.wide as f32, scale, &s.pal);
        let keep = keep.min((w.min(h) as f32 - 1.0) / 2.0).floor().max(0.0);
        let done = s.glass.bend((w as u32, h as u32), &p, keep, 1.0, time).is_ok();
        if done {
            s.curve.rim = Some(kind);
        }
        done
    }
    /// Tell whoever draws what the edges bend where they are now. `on`: things may move at all.
    pub fn follow(&mut self, link: &jobs::Link, on: bool) {
        let wall = self.scenery.as_ref().map(|v| v.scenery.px.clone()).filter(|_| on && self.frost());
        let Some(wall) = wall else {
            if self.follower.is_some() {
                (self.follower, self.asked_for) = (None, None);
            }
            self.fluid.clear();
            self.glimpses.clear();
            for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu].into_iter().flatten()) {
                if s.curve.moving.take().is_some() {
                    let _ = s.glass.ring(None, TURN);
                }
            }
            return;
        };
        let bar = self.bar.iter().filter(|b| self.side.shows(b.0) || !matches!(b.1.what, What::Island(_))).map(|(i, s)| (Slot::Bar(*i), s));
        let rest = [(Slot::Pop, &self.pop), (Slot::Sheet, &self.sheet), (Slot::Menu, &self.menu)];
        let rest = rest.into_iter().filter_map(|(slot, s)| Some((slot, s.as_ref()?)));
        // Where the glass is going to be. The pictures take its shape on the way there, so nothing has to be drawn for that.
        let piece = |(slot, s): (Slot, &Surface)| {
            let to = s.glass.target();
            let r = to.rect.offset(0.0, s.glass.risen());
            let at = rect(r.x.round(), r.y.round(), r.w.round(), r.h.round());
            live::Piece { slot, at, radius: to.radius.min(at.w / 2.0).min(at.h / 2.0), pal: s.coming() }
        };
        let mut glass: Vec<_> = bar.chain(rest).filter(|(_, s)| curved(&s.what) && s.glass.visible()).map(piece).filter(|p| p.at.w >= 8.0 && p.at.h >= 8.0).collect();
        // Behind a menu that lies on other glass of ours is that. A picture from before it opened has it, those of the windows have not.
        if let Some(i) = glass.iter().position(|g| g.slot == Slot::Menu) {
            if glass.iter().any(|g| g.slot != Slot::Menu && meet(g.at, glass[i].at)) {
                glass.remove(i);
            }
        }
        self.fluid.retain(|f| glass.iter().any(|g| g.slot == f.0));
        self.glimpses.retain(|f| glass.iter().any(|g| g.slot == f.0));
        // It finds windows that are not in our list, too, and sleeps where there is none.
        if self.follower.is_some() || !glass.is_empty() {
            let scene = live::Scene { origin: (self.m.x, self.m.y), glass, scale: self.scale, wall, screen: (self.m.w as f32, self.m.h as f32) };
            if self.asked_for.as_ref() != Some(&scene) {
                self.asked_for = Some(scene.clone());
                self.follower.get_or_insert_with(|| Live::new(link, self.m.id)).show(scene);
            }
        }
        let floating = [(Slot::Pop, &mut self.pop), (Slot::Sheet, &mut self.sheet), (Slot::Menu, &mut self.menu)];
        for (slot, s) in self.bar.iter_mut().map(|(i, s)| (Slot::Bar(*i), s)).chain(floating.into_iter().filter_map(|(slot, s)| Some((slot, s.as_mut()?)))) {
            if let Some(Fluid::On { id, brush, ring }) = self.fluid.iter().find(|f| f.0 == slot).map(|f| &f.1) {
                // Those for light glass that is still dark come on together with the rest of it (`recolour`).
                let early = ring.dark != s.pal.dark;
                let turning = s.turned.is_some_and(|t| t.elapsed() < SHIFT);
                if s.curve.moving != Some(*id) && !early && s.glass.ring(Some((brush, ring.over, ring.keep, ring.whole, (&ring.chain).into())), if turning { SHIFT } else { TURN }).is_ok() {
                    s.curve.moving = Some(*id);
                }
            }
        }
    }
    pub fn live(&mut self, slot: Slot, state: live::State) {
        let new = match state {
            live::State::On(r) => self.gfx.pictures(&r.chain).map_or(Fluid::Cannot, |brush| Fluid::On { id: number(), brush, ring: r }),
            live::State::Nothing => Fluid::Nothing(number()),
            live::State::Cannot => Fluid::Cannot,
        };
        self.fluid.retain(|f| f.0 != slot);
        self.fluid.push((slot, new));
    }
    /// What lies behind a whole piece of glass, as soon as it has changed.
    pub fn glimpsed(&mut self, slot: Slot, at: Rect, p: Pixels) {
        self.glimpses.retain(|g| g.0 != slot);
        self.glimpses.push((slot, number(), self.eye.scenery(Arc::new(p), at)));
    }
    /// Give the glass the colours that suit what is behind it now. Returns whether any has changed.
    pub fn recolour(&mut self, st: &State, motion: Motion) -> bool {
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let (mut any, now) = (false, Instant::now());
        let frost = self.style.backdrop == Backdrop::Frost;
        let floating = [(Slot::Pop, &mut self.pop), (Slot::Sheet, &mut self.sheet), (Slot::Menu, &mut self.menu)].into_iter().filter_map(|(slot, s)| Some((Some(slot), s.as_mut()?)));
        let rest = [&mut self.tip, &mut self.cargo].into_iter().flatten().map(|s| (None, s));
        for (slot, s) in self.bar.iter_mut().map(|(i, s)| (Some(Slot::Bar(*i)), s)).chain(floating).chain(rest) {
            let dark = s.better.map(|p| p.dark);
            let ready = match self.fluid.iter().find(|f| Some(f.0) == slot).map(|f| &f.1) {
                _ if !frost => true,
                Some(Fluid::On { ring, .. }) if s.curve.moving.is_some() || Some(ring.dark) == dark => Some(ring.dark) == dark,
                _ => s.curve.shown.is_none() || s.curve.ready.as_ref().is_some_and(|r| Some(r.1 .1 & 1 == 1) == dark),
            };
            let waited = s.awaits.is_some();
            if s.waits(now, ready) {
                // Whoever makes the edges has to be told.
                any |= !waited;
                continue;
            }
            // It may have been waited for already.
            let due = s.next_ink().is_some_and(|t| t <= now) || ready && waited && s.better.is_some();
            let turns = dark.is_some_and(|d| d != s.pal.dark);
            if !due || s.recolour(&cx, &self.style, SHIFT).is_err() {
                continue;
            }
            any = true;
            if let Some((p, bent)) = s.curve.ready.take().filter(|_| turns) {
                if s.glass.bend((p.w, p.h), &p.bgra, bent_part(&p, self.scale, bent.2), if bent.2 { 2.0 } else { 1.0 }, SHIFT).is_ok() {
                    s.curve.shown = Some(bent);
                }
            }
        }
        any
    }
    /// The edge is ready.
    pub fn curve(&mut self, number: u64, p: &Pixels) -> bool {
        for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu].into_iter().flatten()) {
            if let Some((_, bent)) = s.curve.asked.filter(|a| a.0 == number) {
                s.curve.asked = None;
                if s.awaits.is_some() && (bent.1 & 1 == 1) != s.pal.dark {
                    s.curve.ready = Some((p.clone(), bent));
                    return true;
                }
                let time = if bent.2 { Duration::ZERO } else { Duration::from_millis(140) };
                if s.glass.bend((p.w, p.h), &p.bgra, bent_part(p, self.scale, bent.2), if bent.2 { 2.0 } else { 1.0 }, time).is_ok() {
                    s.curve.shown = Some(bent);
                }
                return true;
            }
        }
        false
    }

    /// The picture of a carried window, if any of it is on this screen.
    fn card(&self, c: &Cargo) -> Option<Rect> {
        let (x, y) = self.point(c.at.0 - self.m.x, c.at.1 - self.m.y);
        let (w, h) = views::widgets::PREVIEW;
        let r = rect(x - c.grip.0, y - c.grip.1, w, h);
        (r.right() > 0.0 && r.x < self.ctx.w && r.bottom() > 0.0 && r.y < self.ctx.h).then_some(r)
    }
    pub fn concerns(&self, c: &Cargo) -> bool {
        c.to.is_some_and(|l| l.monitor == self.m.id) || self.card(c).is_some()
    }
    /// The pointer moves with a window, or without one again. Screens next to each other each show
    /// their part of the picture.
    pub fn haul(&mut self, st: &State, motion: Motion, cargo: Option<&Cargo>, dirty: u32) -> Result<()> {
        if cargo.is_none() && self.cargo.is_none() && self.target.is_none() {
            return Ok(());
        }
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let size = (self.m.w as f32, self.m.h as f32);
        let card = cargo.and_then(|c| Some((What::Carried(c.win), self.card(c)?)));
        match (self.cargo.as_mut(), &card) {
            (Some(s), Some((what, r))) => s.update(&cx, what, *r, dirty, None)?,
            (None, Some((what, r))) => {
                // At once: it takes the place of what the pointer was on.
                let pal = self.sight().suit(what, &Curve::default(), px(*r, self.scale), None);
                let s = Surface::new(&cx.on(pal), &self.style, size, what, *r, (0.0, 0.0))?;
                self.panels.Children()?.InsertAtTop(&s.glass.root)?;
                s.glass.show()?;
                self.cargo = Some(s);
            }
            (Some(_), None) => {
                let s = self.cargo.take().unwrap();
                s.glass.pop_out(motion.popover())?;
                self.leaving.push((s, None));
                self.thumbs.clear();
                self.thumbs_for.clear();
            }
            (None, None) => {}
        }
        if self.cargo.is_some() {
            self.thumbs_at = None;
            self.thumbs_for.clear();
            let list = self.wanted_pictures();
            self.thumbs.show(&list, 9.0 * self.scale);
        }

        let k = self.scale;
        let to = cargo.and_then(|c| c.to).filter(|l| l.monitor == self.m.id).map(|l| l.seen.offset(-self.m.x as f32, -self.m.y as f32).inset(3.0 * k, 3.0 * k));
        match (to, &self.target) {
            (Some(to), t) => {
                if t.is_none() {
                    let accent = st.pal.accent;
                    let f = [Frame::new(&self.gfx, size, (2.0 * k).round(), accent)?, Frame::new(&self.gfx, size, 0.0, accent.alpha(0.12))?];
                    for f in &f {
                        self.panels.Children()?.InsertAtBottom(&f.visual)?;
                    }
                    self.target = Some(f);
                }
                for f in self.target.iter().flatten() {
                    // It opens out of the picture.
                    if let (None, Some((_, r))) = (f.at(), &card) {
                        f.go(px(*r, k), 15.0 * k, None, motion.popover())?;
                    }
                    f.go(to, 11.0 * k, motion.follow(), motion.popover())?;
                }
            }
            (None, Some(t)) => {
                for f in t {
                    f.hide(motion.popover())?;
                }
            }
            (None, None) => {}
        }
        Ok(())
    }
    /// The open popover and what is between it and the edge, on the desktop.
    pub fn nest(&self, st: &State) -> Option<Rect> {
        let r = self.pop.as_ref()?.rect;
        let r = if st.cfg.bar.edge == Edge::Bottom { rect(r.x, r.y, r.w, self.ctx.h - r.y) } else { rect(r.x, 0.0, r.w, r.bottom()) };
        Some(px(r, self.scale).offset(self.m.x as f32, self.m.y as f32))
    }
    /// Drop the thumbnail composition device after a display or graphics reset and refresh any open preview.
    pub fn recover_thumbs(&mut self) {
        self.thumbs.recover();
        self.thumbs_for.clear();
        let list = self.wanted_pictures();
        if list.is_empty() {
            self.thumbs_at = None;
        } else {
            self.thumbs_for = list;
            self.thumbs_at = Some(Instant::now());
        }
    }
    /// Rebuild thumbnails only when their composition device has been lost.
    pub fn check_thumbs(&mut self) {
        if !self.thumbs.healthy() {
            self.recover_thumbs();
        }
    }
    /// Live pictures of windows belong to the compositor, not to our glass, so they are placed by hand. They
    /// cannot travel with it: they go when it sets out, and come when it is there.
    fn pictures(&mut self, motion: Motion) {
        let list = self.wanted_pictures();
        let now = Instant::now();
        let there = self.pop.as_ref().map_or(Duration::ZERO, |s| s.glass.left(now));
        let delay = if self.sheet.is_some() { motion.content_out() / 2 } else { motion.popover().max(there) };
        match plan_thumbs(&list, self.thumbs.shows(&list), self.thumbs_at, &self.thumbs_for, now, delay) {
            ThumbPlan::Clear => {
                self.thumbs.clear();
                self.thumbs_at = None;
                self.thumbs_for.clear();
            }
            ThumbPlan::Shown => {
                self.thumbs_at = None;
                self.thumbs_for.clear();
            }
            ThumbPlan::Keep => {}
            ThumbPlan::Wait(at) => {
                if !self.thumbs.any(&list) {
                    // The windows of another app, whose panel this was a moment ago.
                    self.thumbs.clear();
                }
                self.thumbs_for = list;
                self.thumbs_at = Some(at);
            }
        }
    }
    fn wanted_pictures(&self) -> Vec<(isize, Rect)> {
        let k = self.scale;
        [&self.sheet, &self.pop, &self.cargo].into_iter().flatten().flat_map(|s| s.page.out.thumbs.iter().map(move |(h, r)| (*h, px(r.offset(s.rect.x, s.rect.y), k)))).collect()
    }

    /// Take clicks exactly where there is glass.
    fn mask(&mut self, st: &State) {
        let k = self.scale;
        let mut v: Vec<_> = vec![];
        if !matches!(self.side, Side::Here | Side::Corner | Side::CornerPill) && !self.kept_off {
            // A thread at the edge brings the bar back.
            let strip = (2.0 * k).round().max(2.0) as i32;
            let y = if st.cfg.bar.edge == Edge::Bottom { self.m.h - strip } else { 0 };
            v.push((0, y, self.m.w, y + strip, 0));
        }
        let resting: Vec<Rect> = self.bar.iter().filter(|b| self.side.shows(b.0) && matches!(b.1.what, What::Island(_))).map(|b| self.to_the_edge(st, b.0, b.1.rect)).collect();
        for r in resting {
            let r = px(r, k);
            v.push((r.x as i32, r.y as i32, r.right() as i32, r.bottom() as i32, 0));
        }
        for s in self.bar.iter().filter(|b| self.side.shows(b.0)).map(|b| &b.1).chain([&self.pop, &self.sheet, &self.menu].into_iter().flatten()) {
            let r = px(s.rect, k);
            v.push((r.x as i32, r.y as i32, r.right() as i32, r.bottom() as i32, (views::radius(&s.what, s.rect.h) * k) as i32));
        }
        if v != self.region {
            let bounds = smooth_core::layout::input_bounds(&v, self.m.w, self.m.h);
            if bounds != self.input_bounds {
                win::place(self.input, self.m.x + bounds.0, self.m.y + bounds.1, bounds.2, bounds.3);
                self.input_bounds = bounds;
            }
            win::region(self.input, (bounds.0, bounds.1), &v);
            self.region = v;
        }
    }

    /// The part between the middle of an island and the edge of the screen. It belongs to the island
    /// too: the edge is easy to hit, and the pointer is there when it has called the bar. The buttons in
    /// the corners have all of theirs.
    fn to_the_edge(&self, st: &State, i: Island, r: Rect) -> Rect {
        let r = match i {
            Island::ShowDesktop if r.right() > self.ctx.w - layout::MARGIN - 1.0 => rect(r.x, r.y, self.ctx.w - r.x, r.h),
            Island::Tuck if r.x < layout::MARGIN + 1.0 => rect(0.0, r.y, r.right(), r.h),
            _ => r,
        };
        match st.cfg.bar.edge {
            Edge::Bottom => rect(r.x, r.cy(), r.w, self.ctx.h - r.cy()),
            Edge::Top => rect(r.x, 0.0, r.w, r.cy()),
        }
    }

    /// The places whose list changed under its chrome since anyone asked.
    pub fn swapped(&mut self) -> Vec<Slot> {
        let mut out = vec![];
        for (i, s) in &mut self.bar {
            if std::mem::take(&mut s.swapped) {
                out.push(Slot::Bar(*i));
            }
        }
        for (slot, s) in [(Slot::Pop, &mut self.pop), (Slot::Sheet, &mut self.sheet), (Slot::Menu, &mut self.menu)] {
            if let Some(s) = s {
                if std::mem::take(&mut s.swapped) {
                    out.push(slot);
                }
            }
        }
        for s in [&mut self.tip, &mut self.cargo].into_iter().flatten() {
            s.swapped = false;
        }
        out
    }
    pub fn surface(&self, s: Slot) -> Option<&Surface> {
        match s {
            Slot::Menu => self.menu.as_ref(),
            Slot::Sheet => self.sheet.as_ref(),
            Slot::Pop => self.pop.as_ref(),
            Slot::Bar(i) => self.bar.iter().find(|b| b.0 == i).map(|b| &b.1),
        }
    }
    /// Do something to a surface that may paint.
    pub fn with<R>(&mut self, st: &State, motion: Motion, s: Slot, f: impl FnOnce(&Cx, &mut Surface) -> R) -> Option<R> {
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let surface = match s {
            Slot::Menu => self.menu.as_mut(),
            Slot::Sheet => self.sheet.as_mut(),
            Slot::Pop => self.pop.as_mut(),
            Slot::Bar(i) => self.bar.iter_mut().find(|b| b.0 == i).map(|b| &mut b.1),
        }?;
        Some(f(&cx.on(surface.pal), surface))
    }
    /// What is at a point, from the top layer down.
    pub fn hit(&self, st: &State, x: f32, y: f32) -> Option<(Slot, Option<Place>)> {
        let mut slots = vec![Slot::Menu, Slot::Sheet, Slot::Pop];
        // An open panel covers its neighbours.
        let (open, rest): (Vec<_>, Vec<_>) = self.bar.iter().filter(|b| self.side.shows(b.0)).partition(|b| !matches!(b.1.what, What::Island(_)));
        slots.extend(open.into_iter().chain(rest).map(|b| Slot::Bar(b.0)));
        slots.into_iter().find_map(|s| {
            let f = self.surface(s)?;
            let below = || {
                let What::Island(i) = f.what else { return None };
                self.to_the_edge(st, i, f.rect).contains(x, y).then(|| ((x - f.rect.x).min(f.rect.w - 1.0), f.rect.h / 2.0))
            };
            let (lx, ly) = f.local(x, y).or_else(below)?;
            Some((s, f.page.hit(lx, ly)))
        })
    }
    pub fn spot(&self, s: Slot, p: Place) -> Option<(&Spot, Rect)> {
        let f = self.surface(s)?;
        Some((f.page.spot(p)?, f.page.place(p)?.offset(f.rect.x, f.rect.y)))
    }
    pub fn island(&self, i: Island) -> Option<Rect> {
        self.bar.iter().find(|b| b.0 == i).map(|b| b.1.rect)
    }

    /// The pointer is over the apps, at `x` in units of the interface, or no longer there.
    pub fn magnify(&self, x: Option<f32>, motion: Motion) {
        let _ = match x {
            Some(x) => {
                let left = self.island(Island::Apps).map_or(0.0, |r| r.x);
                self.lens.follow((x - left) * self.scale)
            }
            None => Ok(()),
        }
        .and_then(|_| self.lens.strength(x.is_some() as u8 as f32, motion.popover()));
    }
    pub fn lens_to(&self, x: f32) {
        let left = self.island(Island::Apps).map_or(0.0, |r| r.x);
        let _ = self.lens.follow((x - left) * self.scale);
    }

    pub fn levels(&self, v: &[f32; 5], time: Duration) {
        for (_, s) in &self.bar {
            s.page.levels(v, time);
        }
    }
    pub fn has_wave(&self) -> bool {
        self.bar.iter().any(|b| self.side.shows(b.0) && b.1.page.has_wave())
    }

    /// Send islands over the edge (`false`) or bring them back (`true`), in a wave that starts at
    /// `from`, a place along the bar, or ends there. Returns how long the last one is on its way.
    fn carry(&self, st: &State, motion: Motion, from: Option<f32>, which: impl Fn(Island) -> Option<bool>) -> Duration {
        let cx = Cx { gfx: &self.gfx, st, pal: st.pal, motion, ctx: self.ctx, scale: self.scale, lens: &self.lens };
        let x = from.unwrap_or(self.ctx.w / 2.0);
        let dy = if st.cfg.bar.edge == Edge::Bottom { 76.0 } else { -76.0 } * self.scale;
        // The pill alone comes out from below itself.
        let far = |r: Rect| if self.alone { 0.0 } else { (r.x - x).max(x - r.right()).max(0.0) };
        let list: Vec<_> = self.bar.iter().filter_map(|(i, s)| Some((*i, s, &self.carriers.iter().find(|c| c.0 == *i)?.1, which(*i)?))).collect();
        let (first, last) = list.iter().map(|l| far(l.1.rect)).fold((f32::MAX, 0.0f32), |a, f| (a.0.min(f), a.1.max(f)));
        let mut longest = Duration::ZERO;
        for (i, s, c, on) in list {
            let f = far(s.rect);
            // Gathered under the pointer, from where they spread out.
            let pull = if self.alone { 0.0 } else { ((x - s.rect.cx()) * 0.24).clamp(-150.0, 150.0) * self.scale };
            let _ = if on {
                let after = motion.wave(f - first);
                if i == Island::Apps {
                    let _ = s.page.emerge(&cx, x - s.rect.x, after);
                }
                // What grows from less swings further, so the place of the pointer stands out.
                let near = (1.0 - f / 600.0).max(0.0);
                c.enter(Away { x: pull, y: dy, scale: 0.66 - 0.36 * near }, motion.emerge(near), after, motion.content_out())
            } else {
                // The furthest go first, the last one is where the pointer was.
                let after = motion.wave((last - f) * 0.4);
                longest = longest.max(after);
                c.leave(Away { x: pull * 0.6, y: dy, scale: 0.72 }, motion.sink(), after, motion.popover())
            };
        }
        longest + motion.popover()
    }

    /// Step aside, or come back. `from`: where along the bar the pointer is, if it is on this screen.
    pub fn step_aside(&mut self, st: &State, motion: Motion, side: Side, from: Option<f32>) {
        let was = std::mem::replace(&mut self.side, side);
        if was == side {
            return;
        }
        if side.shows(Island::Pill) {
            let alone = matches!(side, Side::Pill | Side::CornerPill);
            self.unseen |= !was.shows(Island::Pill) && self.alone != alone;
            self.alone = alone;
        }
        if side == Side::Here {
            self.foresee(st, motion, was);
        }
        let time = self.carry(st, motion, from, |i| Some(side.shows(i)).filter(|on| *on != was.shows(i)));
        self.clear_at = (side != Side::Here).then(|| Instant::now() + time + Duration::from_millis(200));
        if side == Side::Gone {
            // Gone from the screen altogether, so the system can hand it to the video or the game.
            self.hide_at = Some(Instant::now() + time + Duration::from_millis(60));
            if !self.kept_off {
                win::raise(self.input);
            }
        } else if was == Side::Gone {
            self.wake();
        }
        self.mask(st);
    }
    fn wake(&mut self) {
        self.hide_at = None;
        win::visible(self.show, true);
        win::raise(self.show);
        win::raise(self.input);
    }
    /// Leave the edge to what is full screen: neither the pointer nor clicks end up with us there.
    pub fn keep_off(&mut self, st: &State, on: bool) {
        if std::mem::replace(&mut self.kept_off, on) != on {
            self.mask(st);
        }
    }
    /// The pointer touches the edge where the bar is hidden: answer at once.
    pub fn touched(&mut self, st: &State, motion: Motion, x: f32) {
        let time = motion.bloom();
        if time.is_zero() || self.side == Side::Here {
            return;
        }
        if self.side == Side::Gone {
            self.wake();
            self.hide_at = Some(Instant::now() + time);
        }
        let _ = self.touch.at(x * self.scale, if st.cfg.bar.edge == Edge::Bottom { self.m.h as f32 } else { 0.0 }, time);
    }
    /// An island rises to meet the pointer.
    pub fn lift(&self, st: &State, i: Island, up: bool, motion: Motion) {
        let Some(s) = self.surface(Slot::Bar(i)).filter(|s| i != Island::Apps && (!up || matches!(s.what, What::Island(_)))) else { return };
        let dy = if st.cfg.bar.edge == Edge::Bottom { -3.0 } else { 3.0 } * self.scale;
        let _ = s.glass.lift(if up && !motion.reduced { dy.round() } else { 0.0 }, motion.follow());
    }
    /// Would something of this size show here, with the pointer there on the desktop?
    pub fn touches(&self, (w, h): (f32, f32), at: (i32, i32)) -> bool {
        // As it leans, it takes a little more.
        let (x, y, r) = (at.0 - self.m.x, at.1 - self.m.y, (w.max(h) * self.scale) as i32 + 40);
        x > -r && x < self.m.w + r && y > -r && y < self.m.h + r
    }
    /// Something of the stash hangs on the pointer. Screens next to each other show their part of it.
    pub fn hold(&mut self, motion: Motion, b: &Bitmap, size: (f32, f32), at: (i32, i32), lean: f32) -> Result<()> {
        let k = self.scale;
        if self.held.is_none() {
            if !self.touches(size, at) {
                return Ok(());
            }
            let (w, h) = ((size.0 * k).round(), (size.1 * k).round());
            // By its lower part, so that the place it goes to can be seen.
            let v = Held::new(&self.gfx, b, (w, h), (w / 2.0, h * 0.86), k, motion.follow())?;
            self.panels.Children()?.InsertAtTop(&v.root)?;
            self.held = Some(v);
            // Over windows that stay on top as well.
            self.raise();
        }
        let v = self.held.as_ref().unwrap();
        v.at((at.0 - self.m.x) as f32, (at.1 - self.m.y) as f32)?;
        v.lean(lean, motion.swing())
    }
    /// The button is up. What was held goes into the program below, or is gone at once.
    pub fn let_go(&mut self, motion: Motion, gently: bool) {
        let Some(v) = self.held.take() else { return };
        let time = if gently { motion.popover() } else { Duration::ZERO };
        if !time.is_zero() {
            let _ = v.leave(motion.retreat(), time);
        }
        self.fading_drags.push((v.root, Instant::now() + time));
    }
    pub fn end_flight(&mut self) -> bool {
        let Some(v) = self.shot_flight.take() else { return false };
        let _ = self.panels.Children().and_then(|c| c.Remove(&v));
        true
    }
    /// The picture of a screenshot flies from the pointer into the pill. Says when it is there; `None`
    /// if it cannot go.
    pub fn fly(&mut self, st: &State, motion: Motion, f: &Flight) -> Option<Duration> {
        if st.pill() != Pill::Shot {
            return None;
        }
        let (b, at) = (&f.picture, f.at);
        let time = motion.flight();
        let k = self.scale;
        let pill = self.surface(Slot::Bar(Island::Pill)).filter(|s| !time.is_zero() && self.side.shows(Island::Pill) && matches!(s.what, What::Island(_)))?.rect;
        let to = px(views::bar::shot_place(st)?.offset(pill.x, pill.y), k);
        // As large as the pointer can hold, and all of it on the screen.
        let w = (f.width * k).min(self.m.w as f32 / 3.0);
        let h = w * to.h / to.w;
        let on = |at: i32, size: f32, all: i32| (at as f32 - size / 2.0).clamp(12.0 * k, (all as f32 - size - 12.0 * k).max(12.0 * k));
        let from = rect(on(at.0 - self.m.x, w, self.m.w), on(at.1 - self.m.y, h, self.m.h), w, h);
        let v = smooth_compose::play::fly(&self.gfx, b, k, from, to, views::bar::SHOT_ROUND * k, f.fresh, time).ok()?;
        self.panels.Children().and_then(|c| c.InsertAtTop(&v)).ok()?;
        self.shot_flight = Some(v);
        Some(time)
    }
    /// Something has landed in an island: it gives way for a moment.
    pub fn land(&self, i: Island, motion: Motion) {
        if let Some(s) = self.surface(Slot::Bar(i)).filter(|_| !motion.reduced && self.side.shows(i)) {
            let _ = s.glass.press(true, None).and_then(|_| s.glass.press(false, motion.bounce()));
        }
    }
    /// For games: not even the thread at the edge stays.
    pub fn vanish(&self, gone: bool) {
        win::visible(self.input, !gone);
    }

    /// Finish what was scheduled. Returns when to look again.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut soon = |t: Option<Instant>| {
            if let Some(t) = t {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        };
        for s in self.bar.iter_mut().map(|b| &mut b.1).chain([&mut self.pop, &mut self.sheet, &mut self.menu, &mut self.tip, &mut self.cargo].into_iter().flatten()) {
            soon(s.tick(now));
        }
        self.leaving.retain_mut(|(s, c)| {
            let t = s.tick(now);
            soon(t);
            // A surface on its way out lives until its glass is hidden.
            let keep = s.glass.leaving();
            if !keep {
                let _ = match c {
                    Some(c) => self.bars.Children().and_then(|k| k.Remove(&c.visual)),
                    None => self.panels.Children().and_then(|k| k.Remove(&s.glass.root)),
                };
            }
            keep
        });
        let curves = self.curves(now);
        soon(curves);
        if self.thumbs_at.is_some_and(|t| now >= t) {
            self.thumbs_at = None;
            self.thumbs_for.clear();
            let list = self.wanted_pictures();
            self.thumbs.show(&list, 9.0 * self.scale);
        }
        soon(self.thumbs_at);
        let panels = &self.panels;
        self.fading_drags.retain(|(v, t)| {
            if now >= *t {
                let _ = panels.Children().and_then(|c| c.Remove(v));
            }
            now < *t
        });
        soon(self.fading_drags.iter().map(|f| f.1).min());
        if self.hide_at.is_some_and(|t| now >= t) {
            self.hide_at = None;
            win::visible(self.show, false);
        }
        soon(self.hide_at);
        next
    }
    pub fn raise(&self) {
        if self.side != Side::Gone {
            win::raise(self.show);
            win::raise(self.input);
        } else if !self.kept_off {
            win::raise(self.input);
        }
    }
}

/// Give a picture a number and hand it to the compositor.
fn scene(gfx: &Rc<Gfx>, scenery: Scenery) -> Result<Rc<View>> {
    let soft = |p: &Pixels| -> Result<Layer> {
        let l = gfx.layer()?;
        l.paint(p.w as f32, p.h as f32, 1.0, |q| q.raw(p.w, p.h, &p.bgra))?;
        l.stretch()?;
        Ok(l)
    };
    let soft = [soft(&scenery.soft[0])?, soft(&scenery.soft[1])?];
    Ok(Rc::new(View { id: number(), scenery, soft }))
}
/// How much of the picture of an edge must not be stretched, from each side: its corner, or as much of it as there is.
fn bent_part(p: &Pixels, scale: f32, quick: bool) -> f32 {
    let most = (36.0 * scale * if quick { 0.5 } else { 1.0 }).ceil();
    most.min((p.w.min(p.h) as f32 - 1.0) / 2.0).floor().max(0.0)
}
/// Small things that come and go with the pointer have a plain edge.
fn curved(w: &What) -> bool {
    !matches!(w, What::Tip(_) | What::Carried(_))
}
fn meet(a: Rect, b: Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}
fn holds(a: Rect, b: Rect) -> bool {
    a.x <= b.x && a.y <= b.y && a.right() >= b.right() && a.bottom() >= b.bottom()
}

/// How soon to look again after something has changed.
const SOON: Duration = Duration::from_millis(300);
/// How long all of a piece of glass takes to turn light or dark, or to show another picture.
const TURN: Duration = Duration::from_millis(110);
/// The same where light glass turns dark, or dark glass light: quick, but nothing that jumps at the eye.
pub const SHIFT: Duration = Duration::from_millis(320);

/// What moves behind the edge of a piece of glass, as `live` has it.
enum Fluid {
    On {
        id: u64,
        brush: CompositionSurfaceBrush,
        ring: live::Ring,
    },
    /// Only the desktop is there, since that number.
    Nothing(u64),
    Cannot,
}
fn number() -> u64 {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    NUMBER.fetch_add(1, Relaxed) + 1
}
/// What the last look at a part of the screen has shown, when it was, and how long to wait before the next one.
#[derive(Default)]
struct Gaze {
    view: Option<Rc<View>>,
    when: Option<Instant>,
    pause: Duration,
    /// Something has happened since.
    again: bool,
}
impl Gaze {
    fn knows(&self, at: Rect) -> bool {
        self.view.as_ref().is_some_and(|v| holds(v.scenery.at, at))
    }
}

/// What is behind the glass of this screen, as far as it is known.
struct Sight {
    wall: Option<Rc<View>>,
    live: Option<Rc<View>>,
    strip: Option<Rc<View>>,
    still: bool,
    eye: jobs::Lens,
}
impl Sight {
    /// Whether this glass shows more than the desktop picture. A menu has what was on the screen when it opened.
    fn looks(&self, w: &What) -> bool {
        !self.still && !matches!(w, What::Menu(_))
    }
    /// The last look, if this glass is in it. All of the bar goes by the same one, so its parts cannot disagree.
    fn looked(&self, w: &What, at: Rect) -> Option<&Rc<View>> {
        let v = if matches!(w, What::Island(_)) { &self.strip } else { &self.live };
        v.as_ref().filter(|l| self.looks(w) && holds(l.scenery.at, at))
    }
    /// The best that has been seen there.
    fn known<'a>(&'a self, w: &What, c: &'a Curve, at: Rect) -> Option<&'a Rc<View>> {
        let kept = c.kept.as_ref().filter(|k| self.looks(w) && holds(k.scenery.at, at));
        let shot = c.shot.as_ref().filter(|p| holds(p.scenery.at, at));
        self.looked(w, at).or(kept).or(shot)
    }
    /// Whether nothing better could be had, either.
    fn knows(&self, w: &What, c: &Curve, at: Rect) -> bool {
        self.still || self.known(w, c, at).is_some()
    }
    /// Where nothing is known the desktop has to do: blurred, it is at least the light of this screen.
    fn behind<'a>(&'a self, w: &What, c: &'a Curve, at: Rect) -> Option<&'a Rc<View>> {
        self.known(w, c, at).or(self.wall.as_ref())
    }
    fn suit(&self, w: &What, c: &Curve, at: Rect, was: Option<&Palette>) -> Palette {
        self.wall.as_ref().and_then(|_| self.behind(w, c, at)).map_or(self.eye.theme(), |v| self.eye.suit(&v.scenery, at, was))
    }
}
/// The smallest place that has both in it.
fn around(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    rect(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

/// Takes a picture of a place where glass is about to appear. All in pixels of the screen.
struct Shoot {
    m: (i32, i32, i32, i32),
    k: f32,
    wall: Option<Scenery>,
    still: bool,
    lens: jobs::Lens,
    /// Our own glass, which is not going to be behind itself, and what is known to be behind it.
    own: Vec<(Rect, Option<Scenery>)>,
    /// The pictures it has taken and where they show anything but the desktop, if anybody wants to know.
    frost: bool,
    bare: RefCell<Vec<jobs::Bare>>,
}
impl Shoot {
    /// `None` where only the desktop picture is wanted. The picture never leaves the memory of the program, and goes
    /// when the panel does.
    fn at(&self, r: Rect, over_glass: bool) -> Option<Scenery> {
        self.wall.as_ref()?;
        let r = px(r, self.k);
        if !over_glass && self.still {
            return None;
        }
        // Some more, because a panel may still grow.
        let (_, _, mw, mh) = self.m;
        let more = (if over_glass { 0.0 } else { 40.0 } * self.k).round();
        let (x, y) = ((r.x - more).max(0.0).floor(), (r.y - more).max(0.0).floor());
        let (w, h) = ((r.right() + more).min(mw as f32).ceil() - x, (r.bottom() + more).min(mh as f32).ceil() - y);
        let s = self.take(rect(x, y, w, h), !over_glass, 2)?;
        if self.frost && !over_glass {
            let windows = live::windows().into_iter().map(|t| t.at.offset(-self.m.0 as f32, -self.m.1 as f32).inset(-24.0 * self.k, -24.0 * self.k));
            let holes = self.own.iter().map(|o| o.0.inset(-40.0 * self.k, -40.0 * self.k)).chain(windows).collect();
            self.bare.borrow_mut().push(jobs::Bare { px: s.px.clone(), at: s.at, holes });
        }
        Some(s)
    }
    /// A part of the screen, one point of it for so many, and past our own glass if need be.
    fn take(&self, at: Rect, past: bool, less: u32) -> Option<Scenery> {
        let wall = self.wall.as_ref()?;
        let mut p = smooth_platform::image::screen(self.m.0 + at.x as i32, self.m.1 + at.y as i32, at.w as i32, at.h as i32)?;
        for (hole, behind) in self.own.iter().filter(|_| past) {
            patch(&mut p, at, hole.inset(-2.0, -2.0), wall);
            if let Some(b) = behind {
                // With its shadow.
                let more = -40.0 * self.k;
                patch(&mut p, at, hole.inset(more, more), b);
            }
        }
        let half = p.shrink(p.w / less, p.h / less);
        Some(self.lens.scenery(Arc::new(half), at))
    }
}
/// Put another picture where something of ours is in the way, as far as it reaches.
fn patch(p: &mut Pixels, at: Rect, hole: Rect, wall: &Scenery) {
    let (x, y) = (hole.x.max(wall.at.x), hole.y.max(wall.at.y));
    let hole = rect(x, y, hole.right().min(wall.at.right()) - x, hole.bottom().min(wall.at.bottom()) - y);
    let (kx, ky) = (wall.px.w as f32 / wall.at.w, wall.px.h as f32 / wall.at.h);
    let to = |v: f32, max: u32| v.clamp(0.0, max as f32) as u32;
    for y in to(hole.y - at.y, p.h)..to(hole.bottom() - at.y, p.h) {
        for x in to(hole.x - at.x, p.w)..to(hole.right() - at.x, p.w) {
            let u = (((x as f32 + at.x - wall.at.x) * kx) as u32).min(wall.px.w - 1);
            let v = (((y as f32 + at.y - wall.at.y) * ky) as u32).min(wall.px.h - 1);
            let (a, b) = (((y * p.w + x) * 4) as usize, ((v * wall.px.w + u) * 4) as usize);
            p.bgra[a..a + 4].copy_from_slice(&wall.px.bgra[b..b + 4]);
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.thumbs.clear();
        self.strip = None;
        crate::uia::forget(self.input);
        crate::drop::refuse(self.input);
        win::destroy(self.input);
        win::destroy(self.show);
    }
}

#[derive(Debug, PartialEq)]
enum ThumbPlan {
    Clear,
    Shown,
    Keep,
    Wait(Instant),
}

/// Decide whether live window previews need a new reveal timer. Repeated refreshes while a popover
/// is still opening must keep the first deadline instead of pushing it forward indefinitely.
fn plan_thumbs(list: &[(isize, Rect)], shown: bool, pending_at: Option<Instant>, pending_for: &[(isize, Rect)], now: Instant, delay: Duration) -> ThumbPlan {
    if list.is_empty() {
        return ThumbPlan::Clear;
    }
    if shown {
        return ThumbPlan::Shown;
    }
    if pending_at.is_some() && pending_for == list {
        return ThumbPlan::Keep;
    }
    ThumbPlan::Wait(now + delay)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refreshes_do_not_starve_pending_window_previews() {
        let t0 = Instant::now();
        let delay = Duration::from_millis(180);
        let a = [(1, rect(10.0, 20.0, 160.0, 90.0))];
        let b = [(2, rect(10.0, 20.0, 160.0, 90.0))];

        assert_eq!(plan_thumbs(&a, false, None, &[], t0, delay), ThumbPlan::Wait(t0 + delay));
        // Another refresh arrives before the reveal deadline: keep the original deadline.
        assert_eq!(plan_thumbs(&a, false, Some(t0 + delay), &a, t0 + Duration::from_millis(80), delay), ThumbPlan::Keep);
        // Once shown on a healthy device, no extra timer is armed.
        assert_eq!(plan_thumbs(&a, true, None, &[], t0 + delay, delay), ThumbPlan::Shown);
        // Switching to another app reschedules for the new target.
        assert_eq!(plan_thumbs(&b, false, Some(t0 + delay), &a, t0 + Duration::from_millis(100), delay), ThumbPlan::Wait(t0 + Duration::from_millis(100) + delay));
        // If the preview device is lost (`shown == false`), a refresh schedules recovery immediately.
        assert_eq!(plan_thumbs(&a, false, None, &[], t0 + Duration::from_secs(5), delay), ThumbPlan::Wait(t0 + Duration::from_secs(5) + delay));
        assert_eq!(plan_thumbs(&[], false, Some(t0 + delay), &a, t0, delay), ThumbPlan::Clear);
    }
    #[test]
    fn our_own_glass_is_painted_over_with_the_desktop() {
        let mut p = Pixels { w: 20, h: 10, bgra: vec![0; 800] };
        let px = Arc::new(Pixels { w: 50, h: 50, bgra: vec![200; 10000] });
        let wall = Scenery { px: px.clone(), steps: [px.clone(), px.clone(), px.clone()], soft: [px.clone(), px], at: rect(0.0, 0.0, 100.0, 100.0), blur: 1.0 };
        // It reaches over two edges of the picture.
        patch(&mut p, rect(80.0, 90.0, 20.0, 10.0), rect(90.0, 95.0, 40.0, 40.0), &wall);
        let at = |x: usize, y: usize| p.bgra[(y * 20 + x) * 4];
        assert_eq!((at(9, 5), at(10, 4), at(10, 5), at(19, 9)), (0, 0, 200, 200));
    }
    #[test]
    fn a_patch_ends_where_its_picture_ends() {
        let mut p = Pixels { w: 40, h: 10, bgra: vec![0; 1600] };
        // Half as sharp as the screen, and only of a part of it: dark on the left, bright on the right.
        let bgra = (0..50).flat_map(|i| if i % 10 < 5 { [100; 4] } else { [200; 4] }).collect();
        let px = Arc::new(Pixels { w: 10, h: 5, bgra });
        let part = Scenery { px: px.clone(), steps: [px.clone(), px.clone(), px.clone()], soft: [px.clone(), px], at: rect(110.0, 50.0, 20.0, 10.0), blur: 1.0 };
        patch(&mut p, rect(100.0, 50.0, 40.0, 10.0), rect(90.0, 40.0, 100.0, 100.0), &part);
        let at = |x: usize| p.bgra[(5 * 40 + x) * 4];
        assert_eq!((at(9), at(10), at(19), at(20), at(29), at(30)), (0, 100, 100, 200, 200, 0));
    }
    #[test]
    fn floating_panels_leave_their_islands_in_place() {
        let look = smooth_platform::util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "en", accent: None };
        let mut st = State::new(Default::default(), look);
        for floating in [false, true, false] {
            st.cfg.bar.floating_panels = floating;
            for what in [What::Start, What::Home, What::Clips, What::Code, What::Shot, What::Update] {
                assert_eq!(grows_from(&st, &what), (!floating).then_some(Island::Pill));
            }
            assert_eq!(grows_from(&st, &What::Quick(Quick::Main)), (!floating).then_some(Island::Status));
            assert_eq!(grows_from(&st, &What::Widget(Island::Github)), None);
        }
    }
    #[test]
    fn the_bar_leaves_only_when_nobody_needs_it() {
        let away = Scene { away: true, ..Default::default() };
        assert_eq!(Side::of(Scene { news: true, middle: true, ..Default::default() }), Side::Here);
        assert_eq!(Side::of(away), Side::Gone);
        assert_eq!(Side::of(Scene { revealed: true, ..away }), Side::Here);
        assert_eq!(Side::of(Scene { used: true, news: true, ..away }), Side::Here);
        assert_eq!(Side::of(Scene { news: true, middle: true, ..away }), Side::Pill);
        assert_eq!(Side::of(Scene { middle: true, ..away }), Side::Panel);
        assert!(Side::Pill.shows(Island::Pill) && !Side::Pill.shows(Island::Apps));
        // Put away by hand, the button to bring it back stays.
        let tucked = Scene { tucked: true, ..away };
        assert_eq!(Side::of(tucked), Side::Corner);
        assert_eq!(Side::of(Scene { middle: true, ..tucked }), Side::Corner);
        assert_eq!(Side::of(Scene { news: true, ..tucked }), Side::CornerPill);
        assert_eq!(Side::of(Scene { used: true, ..tucked }), Side::Here);
        assert!([Side::Corner, Side::CornerPill].iter().all(|s| s.shows(Island::Tuck) && !s.shows(Island::Apps)));
    }
}
