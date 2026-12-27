//! What the edge of the glass bends, as it moves. In the middle Windows blurs what is behind by itself (`Gfx::frost`), but nobody
//! can bend that. So the windows there are taken as the system draws them, straight on the graphics card, and shown through the edge
//! alone by `smooth_compose::lens`. Nothing passes through the processor but the orders. Only when something changes behind an edge
//! is anything drawn, and then only that edge; a window that does not change sends no pictures at all.
//!
//! Windows are asked for one by one and not the whole screen, so ours need not be hidden from pictures of the screen, and
//! nothing that lies in front of them can get in. Where only the desktop is behind the glass none of this is needed (`State::Nothing`).
//! In front of a window that cannot be taken the edge has nothing but its light, there and nowhere else. How much of the card all this
//! may take is up to `pace`.
use crate::jobs::{Link, Msg};
use crate::overlay::Slot;
use crate::pace::{self, Fine, Pace};
use smooth_compose::lens::{self, bands, Lens, Pane};
use smooth_core::color::Palette;
use smooth_core::optics::Cut;
use smooth_core::{rect, Rect};
use smooth_platform::image::Pixels;
use smooth_platform::wins;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A piece of glass on one screen, in whole pixels of it: where it is, or where it will be in a moment.
#[derive(Clone, Copy, PartialEq)]
pub struct Piece {
    pub slot: Slot,
    pub at: Rect,
    pub radius: f32,
    pub pal: Palette,
}
impl Piece {
    /// How wide its edge is.
    fn wide(&self, scale: f32) -> f32 {
        self.pal.cut.bevel(self.at.w / scale, self.at.h / scale) * scale
    }
    /// Whether that has all of it.
    fn whole(&self, scale: f32) -> bool {
        self.pal.cut.whole(self.at.w / scale, self.at.h / scale)
    }
}
/// What there is to show, on one screen.
#[derive(Clone)]
pub struct Scene {
    pub origin: (i32, i32),
    pub glass: Vec<Piece>,
    pub scale: f32,
    /// The desktop, of the whole screen.
    pub wall: Arc<Pixels>,
    pub screen: (f32, f32),
}
impl PartialEq for Scene {
    fn eq(&self, o: &Scene) -> bool {
        (self.origin, self.scale, self.screen) == (o.origin, o.scale, o.screen) && self.glass == o.glass && Arc::ptr_eq(&self.wall, &o.wall)
    }
}
/// Everything that can be seen in the edge of a piece of glass lies in this part of the desktop, but not in the hole in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Zone {
    pub at: Rect,
    pub hole: Option<Rect>,
}
impl Zone {
    pub fn bands(&self) -> impl Iterator<Item = Rect> {
        bands(self.at, self.hole.map(|h| (h, 0.0))).into_iter().filter(|b| b.w > 0.0 && b.h > 0.0)
    }
    pub fn touches(&self, r: &Rect) -> bool {
        self.bands().any(|b| meet(&b, r))
    }
}
fn meet(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}
fn covers(a: &Rect, b: &Rect) -> bool {
    a.x <= b.x && a.y <= b.y && a.right() >= b.right() && a.bottom() >= b.bottom()
}
impl Scene {
    fn piece(&self, slot: Slot) -> Option<&Piece> {
        self.glass.iter().find(|g| g.slot == slot)
    }
    fn zone(&self, g: &Piece) -> Zone {
        Zone::of(g.at, g.wide(self.scale), &g.pal.cut, self.scale, self.origin, self.screen)
    }
}
impl Zone {
    /// For glass at `glass` on a screen, with an edge `wide` pixels wide.
    pub fn of(glass: Rect, wide: f32, cut: &Cut, scale: f32, origin: (i32, i32), screen: (f32, f32)) -> Zone {
        let soft = (cut.blurs(scale)[1] * 2.6).ceil();
        // The steep rim mirrors what lies beside the glass, as far away as it is wide itself.
        let out = wide.ceil() + soft;
        // As much as before where it reaches beyond the screen, so that nothing has to be made anew while it is moved about.
        let (w, h) = ((glass.w + 2.0 * out).min(screen.0), (glass.h + 2.0 * out).min(screen.1));
        let x = (glass.x - out).min(screen.0 - w).max(0.0);
        let y = (glass.y - out).min(screen.1 - h).max(0.0);
        let deep = (wide * cut.reach()).ceil() + soft;
        let hole = glass.inset(deep, deep);
        let to = |r: Rect| r.offset(origin.0 as f32, origin.1 as f32);
        Zone { at: to(rect(x, y, w, h)), hole: Some(to(hole)).filter(|h| h.w > 16.0 && h.h > 16.0) }
    }
}
/// Pictures of an edge, for the compositor. Made on one thread and handed to another, which DXGI allows.
pub struct Ring {
    pub chain: IDXGISwapChain1,
    /// Drawn for dark glass, or for light.
    pub dark: bool,
    /// How far they go on around the glass, and how much of them is not to be stretched, from its outline inwards. In pixels.
    pub over: f32,
    pub keep: f32,
    /// They show the middle, too.
    pub whole: bool,
}
unsafe impl Send for Ring {}
pub enum State {
    /// From now on they show what is behind the edge.
    On(Ring),
    /// Only the desktop is.
    Nothing,
    /// Nothing that is can be taken.
    Cannot,
}
pub(crate) enum Order {
    Show(Box<Scene>),
    /// Windows have moved, come or gone.
    Moved,
    /// A window has a new picture.
    Picture,
    End,
}

/// Dropped, it ends.
pub struct Live {
    to: Sender<Order>,
}
impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.to.send(Order::End);
    }
}
impl Live {
    pub fn new(link: &Link, monitor: isize) -> Live {
        let (to, from) = channel();
        let (link, again) = (link.clone(), to.clone());
        smooth_platform::util::thread("live", move || {
            Work { link, monitor, to: again, from, scene: None, card: None, told: vec![], blocked: None, failed: 0, refused: Refused::default(), notes: Notes::new() }.run();
        });
        Live { to }
    }
    pub fn show(&self, s: Scene) {
        let _ = self.to.send(Order::Show(Box::new(s)));
    }
    pub fn moved(&self) {
        let _ = self.to.send(Order::Moved);
    }
}

/// Without anything behind the glass the graphics card gets its memory back after a while.
const IDLE: Duration = Duration::from_secs(8);
/// How long to follow the windows by their places after one was heard to move, and how often. While somebody has hold of one: as
/// long as that lasts.
pub(crate) const FOLLOW: Duration = Duration::from_millis(250);
pub(crate) const STEP: Duration = Duration::from_millis(16);
const LONG: Duration = Duration::from_secs(60);
/// No more windows than this are taken for one edge. In front of the others, the lowest, it has only its light.
pub(crate) const MOST: usize = 5;
/// Where there are so many of them there is not much to be seen of any.
const HEAP: usize = 20;
/// The card rests this many times as long as it works for us.
pub(crate) const REST: u32 = 5;
/// As many pictures as the window sends, up to the sixty a second of most screens. With any longer step than theirs a film falls out
/// of time: at 33 ms, one with 25 pictures a second was seen with 17, unevenly. A little less than theirs, or some would come too
/// early by a hair. A card that takes long over them still gets its rest (`Rhythm::step`), and what stands still costs nothing.
pub(crate) const EVERY: Duration = Duration::from_millis(13);
/// The pictures go on this far around the glass, in units of the interface: the compositor cuts it out.
const OVER: f32 = 3.0;
/// Pictures that a chain has.
const BUFFERS: u32 = 3;
/// Each picture is a copy of the whole window. After so many of them in a row that show nothing new near an edge, like a film in the
/// middle of the screen, they are only asked for now and then, until something does.
pub(crate) const ELSEWHERE: u32 = 30;
pub(crate) const SELDOM: Duration = Duration::from_millis(80);
/// What Windows says about where something has changed is taken at its word for so long. Then the edge is drawn all the same, so that
/// it can never stay wrong.
pub(crate) const SURE: Duration = Duration::from_secs(1);
/// How long after something has changed behind an edge the interface is told, which has to find out whether light or dark letters
/// suit it now. Whatever comes until then is told along with it.
pub(crate) const TELL: Duration = Duration::from_millis(500);
/// How often a look is taken at all that lies behind a piece of glass, for as long as something changes there: a few points of it, to
/// know whether light or dark glass suits it. And how often to ask whether the card has them ready.
const GLANCE: Duration = Duration::from_millis(100);
const READY: Duration = Duration::from_millis(3);
/// How long to wait finely for the next picture after the last one.
pub(crate) const LIVELY: Duration = Duration::from_millis(500);

/// What was said last about a piece of glass.
#[derive(Clone, Copy, PartialEq)]
enum Told {
    On,
    Nothing,
    Cannot,
}
struct Work {
    link: Link,
    monitor: isize,
    to: Sender<Order>,
    from: Receiver<Order>,
    scene: Option<Scene>,
    card: Option<Card>,
    told: Vec<(Slot, Told)>,
    /// Not again before then: it did not work, so many times in a row.
    blocked: Option<Instant>,
    failed: u32,
    refused: Refused,
    notes: Notes,
}
impl Work {
    fn run(&mut self) {
        let (mut follow, mut held): (Option<Instant>, Option<Instant>) = (None, None);
        let (mut list_again, mut pending) = (true, false);
        let mut unused: Option<Instant> = None;
        // When to say that something has changed, and whether behind the bar and behind anything else.
        let mut tell: Option<(Instant, bool, bool)> = None;
        let mut fine: Option<(Fine, Instant)> = None;
        let mut all: Vec<Top> = vec![];
        // The glass is somewhere else, but the windows are the same.
        let mut again = false;
        loop {
            let now = Instant::now();
            // Whatever is to be listed anew has to wait for nobody.
            let at_once = (list_again && self.scene.is_some() && self.blocked.is_none()).then_some(Duration::ZERO);
            let mut waits = vec![
                at_once,
                follow.map(|_| STEP),
                unused.map(|t| t.saturating_duration_since(now)),
                tell.map(|t| t.0.saturating_duration_since(now)),
                self.blocked.map(|t| t.saturating_duration_since(now)),
                self.refused.next(now),
                fine.as_ref().map(|f| (f.1 + LIVELY).saturating_duration_since(now)),
            ];
            if let Some(c) = self.card.as_mut().filter(|c| !c.canvases.is_empty()) {
                let step = c.pace.rhythm.step();
                waits.extend(c.canvases.iter().map(|v| v.glance.next(now, step, v.waits(&c.shots))));
                waits.push(pending.then(|| c.pace.wait(now).unwrap_or_default()));
                waits.push(c.canvases.iter().filter_map(|c| c.doubt).min().filter(|_| !pending).map(|t| (t + SURE).saturating_duration_since(now)));
                waits.extend(c.shots.iter().filter(|s| s.last.is_none()).map(|s| Some((s.since + FIRST).saturating_duration_since(now))));
            }
            let first = match waits.into_iter().flatten().min() {
                Some(t) => match self.from.recv_timeout(t) {
                    Ok(o) => Some(o),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match self.from.recv() {
                    Ok(o) => Some(o),
                    Err(_) => return,
                },
            };
            let now = Instant::now();
            for o in first.into_iter().chain(std::iter::from_fn(|| self.from.try_recv().ok())).collect::<Vec<_>>() {
                match o {
                    Order::Show(s) => {
                        let (new, other) = self.exchange(*s);
                        (list_again, again, pending) = (list_again || new, again || other, true);
                    }
                    Order::Moved => {
                        list_again = true;
                        follow = Some(now + FOLLOW);
                    }
                    Order::Picture => pending = true,
                    Order::End => return,
                }
            }
            // Should Windows forget to say that it was let go, that is not for ever.
            if wins::HELD.load(Relaxed) && follow.is_some() && now < *held.get_or_insert(now + LONG) {
                follow = Some(now + FOLLOW);
            }
            follow = follow.filter(|t| *t > now);
            if follow.is_none() {
                held = None;
            }
            fine = fine.filter(|f| now < f.1 + LIVELY);
            // One that never sends anything must not keep the others from being seen.
            let silent = self.card.iter().flat_map(|c| &c.shots).filter(|s| s.last.is_none() && now >= s.since + FIRST).map(|s| s.window);
            let silent: Vec<_> = silent.collect();
            for h in silent {
                self.notes.say("a window sends no pictures");
                self.refused.add(h, now, SILENT);
                list_again = true;
            }
            if let Some((_, bar, other)) = tell.take_if(|t| t.0 <= now) {
                self.link.send(Msg::Changed(self.monitor, bar, other));
            }
            if unused.is_some_and(|t| t <= now) {
                (self.card, unused) = (None, None);
            }
            list_again |= self.refused.over(now);
            if self.blocked.is_some_and(|t| t <= now) {
                (self.blocked, list_again) = (None, true);
            }
            let Some(scene) = self.scene.clone() else { continue };
            if self.blocked.is_some() {
                self.say_all(Told::Cannot);
                continue;
            }
            // While they are followed it is enough to ask those that are known where they are.
            let mut moved = false;
            if !list_again && (follow.is_some() || again) {
                all.iter_mut().for_each(|t| moved |= t.look());
            }
            if list_again || moved || std::mem::take(&mut again) {
                if list_again {
                    all = windows();
                }
                (list_again, again) = (false, false);
                let mut found: Vec<(Slot, Vec<Seen>)> = vec![];
                for g in &scene.glass {
                    match behind(&all, &scene.zone(g), |w| self.refused.has(w)) {
                        Some(v) if v.is_empty() => self.say(g.slot, Told::Nothing),
                        Some(v) => found.push((g.slot, v)),
                        None => self.say(g.slot, Told::Cannot),
                    }
                }
                if found.is_empty() {
                    if let Some(c) = &mut self.card {
                        c.shots.clear();
                        c.canvases.clear();
                        unused = unused.or(Some(now + IDLE));
                    }
                    pending = false;
                } else {
                    unused = None;
                    match self.take(&scene, &found) {
                        Ok(other) => pending |= other,
                        // One that has just been closed, or one Windows keeps to itself. The others are no worse for it.
                        Err(Taking::Window(h, e)) => {
                            self.notes.say(&format!("a window cannot be taken: {e}"));
                            self.refused.add(h, now, REFUSED);
                            list_again = true;
                            continue;
                        }
                        Err(Taking::Card(e)) => {
                            self.fail("take", &e);
                            continue;
                        }
                    }
                }
            }
            let Some(card) = self.card.as_mut().filter(|c| !c.canvases.is_empty()) else { continue };
            pending |= card.canvases.iter().any(|c| c.doubt.is_some_and(|t| t + SURE <= now));
            if pending && card.pace.wait(now).is_none() {
                pending = false;
                match card.draw(&scene) {
                    Ok(drawn) => {
                        // Some could not be handed over yet.
                        pending = card.canvases.iter().any(|c| c.fresh && drawn.contains(&c.slot));
                        if !drawn.is_empty() {
                            self.failed = 0;
                            crate::fuse::stir();
                            self.notes.frame(&card.pace.rhythm, card.handed);
                            fine = Some((fine.map_or_else(Fine::new, |f| f.0), now));
                        }
                        for slot in &drawn {
                            let t = tell.get_or_insert((now + TELL, false, false));
                            match slot {
                                Slot::Bar(_) => t.1 = true,
                                _ => t.2 = true,
                            }
                        }
                        // The first picture of new ones may not have been handed over yet. Nobody should be shown nothing.
                        let there: Vec<Slot> = card.canvases.iter().filter(|c| c.given > 0 && drawn.contains(&c.slot)).map(|c| c.slot).collect();
                        for slot in there {
                            self.say(slot, Told::On);
                        }
                    }
                    Err(Taking::Window(h, e)) => {
                        self.notes.say(&format!("a window sends pictures that cannot be used: {e}"));
                        self.refused.add(h, now, REFUSED);
                        list_again = true;
                    }
                    Err(Taking::Card(e)) => self.fail("draw", &e),
                }
            }
            if let Some(card) = &mut self.card {
                match card.glance(&scene, now) {
                    Ok(seen) => {
                        for (slot, at, p) in seen {
                            self.link.send(Msg::Glimpse(self.monitor, slot, at, p));
                        }
                    }
                    Err(e) => self.fail("look", &e),
                }
            }
        }
    }
    /// There is something else to show. Returns whether there is glass that was not there before, and whether any is in another place.
    fn exchange(&mut self, new: Scene) -> (bool, bool) {
        let old = self.scene.replace(new);
        let Some(new) = &self.scene else { return (false, false) };
        self.told.retain(|t| new.piece(t.0).is_some());
        let same = old.as_ref().is_some_and(|o| (o.origin, o.scale, o.screen) == (new.origin, new.scale, new.screen));
        let wall = old.as_ref().is_some_and(|o| Arc::ptr_eq(&o.wall, &new.wall));
        if let Some(c) = &mut self.card {
            c.canvases.retain(|c| new.piece(c.slot).is_some());
            for c in &mut c.canvases {
                let was = old.as_ref().and_then(|o| o.piece(c.slot));
                c.fresh |= !same || !wall || was != new.piece(c.slot);
                // Other colours make no difference to what is behind it.
                c.glance.stale |= !same || !wall || was.map(|p| p.at) != new.piece(c.slot).map(|p| p.at);
            }
        }
        let was = |g: &Piece| old.as_ref().and_then(|o| o.piece(g.slot)).copied();
        (!same || new.glass.iter().any(|g| was(g).is_none()), new.glass.iter().any(|g| was(g).is_none_or(|o| (o.at, o.pal.cut, o.pal.dark) != (g.at, g.pal.cut, g.pal.dark))))
    }
    fn say_all(&mut self, t: Told) {
        for slot in self.scene.iter().flat_map(|s| &s.glass).map(|g| g.slot).collect::<Vec<_>>() {
            self.say(slot, t);
        }
    }
    /// Tell the interface, once.
    fn say(&mut self, slot: Slot, t: Told) {
        let last = self.told.iter().position(|o| o.0 == slot);
        if last.is_some_and(|i| self.told[i].1 == t) {
            return;
        }
        let state = match t {
            Told::Nothing => State::Nothing,
            Told::Cannot => State::Cannot,
            Told::On => match self.card.as_ref().and_then(|c| c.canvases.iter().find(|c| c.slot == slot)) {
                Some(Canvas { chain: Some(chain), over, keep, whole, worn, .. }) => State::On(Ring { chain: chain.clone(), dark: worn.dark, over: *over, keep: *keep, whole: *whole }),
                _ => return,
            },
        };
        match last {
            Some(i) => self.told[i].1 = t,
            None => self.told.push((slot, t)),
        }
        if t != Told::On {
            if let Some(c) = &mut self.card {
                c.canvases.retain(|c| c.slot != slot);
            }
        }
        self.link.send(Msg::Live(self.monitor, slot, state));
    }
    /// Returns whether that changes any picture.
    fn take(&mut self, scene: &Scene, found: &[(Slot, Vec<Seen>)]) -> std::result::Result<bool, Taking> {
        if self.card.is_none() {
            let t = Instant::now();
            if !GraphicsCaptureSession::IsSupported()? {
                return Err(Error::empty().into());
            }
            // Nobody is asked anything: for a program from outside the shop this only says that we mean it.
            let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|a| a.join());
            let c = Card::new(pace::device_for(self.monitor)?)?;
            self.notes.say(&format!("{} ready in {:.0} ms", c.name, t.elapsed().as_secs_f32() * 1000.0));
            self.card = Some(c);
        }
        let card = self.card.as_mut().unwrap();
        card.canvases.retain(|c| found.iter().any(|f| f.0 == c.slot));
        for (slot, _) in found {
            let Some(g) = scene.piece(*slot) else { continue };
            let size = Canvas::size(g, scene.scale);
            let i = card.canvases.iter().position(|c| c.slot == *slot);
            // Glass that turns light or dark gets pictures of its own for that. The interface lets them take the place of the others together
            // with all the rest of it: two clocks would never agree to the very frame, and the middle would be seen as a stripe.
            if i.map(|i| &card.canvases[i]).is_none_or(|c| (c.size, c.worn.dark, c.whole) != (size, g.pal.dark, g.whole(scene.scale))) {
                let (chain, target) = Canvas::show(card, size)?;
                let mut c = Canvas::new(card, g, scene, Some(chain), target)?;
                if let Some(old) = i.map(|i| &mut card.canvases[i]).filter(|o| o.size == size) {
                    // What lies behind it is the same.
                    c.glance = std::mem::take(&mut old.glance);
                }
                match i {
                    Some(i) => card.canvases[i] = c,
                    None => card.canvases.push(c),
                }
                // The interface has to be given the new ones, but only once there is something in them.
                self.told.retain(|t| t.0 != *slot);
            }
        }
        // Windows counts what waits to be shown for all of them together. With room for one only, each would wait for the one before.
        let _ = card.device.cast::<IDXGIDevice1>().and_then(|d| unsafe { d.SetMaximumFrameLatency((card.canvases.len() as u32 + 1).min(16)) });
        card.aim(found, &self.to)
    }
    /// Not again for a while. Longer where the card itself is gone: that may have been our doing.
    fn fail(&mut self, what: &str, e: &Error) {
        let lost = self.card.as_ref().is_some_and(|c| pace::lost(&c.device));
        self.notes.say(&format!("{what}: {e}{}", if lost { ", the graphics driver was started again" } else { "" }));
        self.card = None;
        self.blocked = Some(Instant::now() + if lost { AGAIN_LOST } else { (AGAIN * 2u32.pow(self.failed.min(6))).min(AGAIN_LOST) });
        self.failed += 1;
        self.say_all(Told::Cannot);
        if lost {
            self.link.send(Msg::CardLost);
        }
    }
}

/// What went wrong when windows were to be taken: something with one of them, or with everything.
enum Taking {
    Window(isize, Error),
    Card(Error),
}
impl From<Error> for Taking {
    fn from(e: Error) -> Taking {
        Taking::Card(e)
    }
}
/// How long to leave a window alone that could not be taken, at first, and how long to wait for the first picture of one.
pub(crate) const REFUSED: Duration = Duration::from_secs(5);
pub(crate) const SILENT: Duration = Duration::from_secs(30);
pub(crate) const FIRST: Duration = Duration::from_millis(800);
/// The same for everything, and where the graphics card itself was gone.
const AGAIN: Duration = Duration::from_secs(10);
const AGAIN_LOST: Duration = Duration::from_secs(600);

/// Windows that could not be taken, until when not to try again, and how often it went wrong. Some never can be, so each time
/// they are left alone for twice as long.
#[derive(Default)]
pub(crate) struct Refused(Vec<(isize, Option<Instant>, u32)>);
impl Refused {
    pub fn add(&mut self, window: isize, now: Instant, least: Duration) {
        let times = self.0.iter().find(|r| r.0 == window).map_or(0, |r| r.2);
        self.0.retain(|r| r.0 != window);
        // Not more than there can be reason for. The oldest are most likely closed by now.
        if self.0.len() > 50 {
            self.0.remove(0);
        }
        self.0.push((window, Some(now + (least * 2u32.pow(times.min(7))).min(AGAIN_LOST)), times + 1));
    }
    pub fn has(&self, window: isize) -> bool {
        self.0.iter().any(|r| r.0 == window && r.1.is_some())
    }
    /// How long until one of them may be tried again.
    pub fn next(&self, now: Instant) -> Option<Duration> {
        self.0.iter().filter_map(|r| Some(r.1?.saturating_duration_since(now))).min()
    }
    /// Whether any may be tried again now that could not be before.
    pub fn over(&mut self, now: Instant) -> bool {
        let mut some = false;
        for r in self.0.iter_mut().filter(|r| r.1.is_some_and(|t| t <= now)) {
            (r.1, some) = (None, true);
        }
        some
    }
}

/// A window on the desktop that can be seen, and whether it wants to be kept out of pictures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Top {
    pub window: isize,
    pub at: Rect,
    pub kept: bool,
}
impl Top {
    /// Where is it now? Returns whether that is somewhere else.
    pub fn look(&mut self) -> bool {
        let at = place(HWND(self.window as _)).unwrap_or(self.at);
        std::mem::replace(&mut self.at, at) != at
    }
}
/// All of them but ours, from the top.
pub(crate) fn windows() -> Vec<Top> {
    struct Find {
        own: u32,
        found: Vec<Top>,
    }
    unsafe extern "system" fn each(h: HWND, p: LPARAM) -> BOOL {
        unsafe {
            let f = &mut *(p.0 as *mut Find);
            // The quickest first: there are hundreds of them, and hardly any can be seen.
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return true.into();
            }
            let mut own = 0;
            GetWindowThreadProcessId(h, Some(&mut own));
            let style = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            // Nothing can be seen of the ones that let every click through, or hardly anything.
            if own == f.own || style.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT) || cloaked(h) {
                return true.into();
            }
            let mut name = [0u16; 32];
            let n = GetClassNameW(h, &mut name) as usize;
            // The desktop. Its picture is known.
            if matches!(String::from_utf16_lossy(&name[..n]).as_str(), "Progman" | "WorkerW") {
                return true.into();
            }
            if let Some(at) = place(h).filter(|r| r.w >= 2.0 && r.h >= 2.0) {
                let mut kept = 0;
                f.found.push(Top { window: h.0 as isize, at, kept: GetWindowDisplayAffinity(h, &mut kept).is_ok() && kept != 0 });
            }
            true.into()
        }
    }
    let mut f = Find { own: std::process::id(), found: vec![] };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize)) };
    f.found
}
/// A window that can be seen in the edge of a piece of glass, and whether its picture is taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seen {
    pub window: isize,
    pub at: Rect,
    pub taken: bool,
}
/// The windows that can be seen in the edge of a piece of glass, from the top, down to the first that covers all of it. `None` if
/// there would be nothing but light in that. `refused`: those that cannot be taken, besides the ones that say so themselves.
pub(crate) fn behind(all: &[Top], zone: &Zone, refused: impl Fn(isize) -> bool) -> Option<Vec<Seen>> {
    let mut found: Vec<Seen> = vec![];
    for t in all.iter().filter(|t| zone.touches(&t.at)) {
        // As much of it as there is to see may be behind another one.
        let (x, y) = (t.at.x.max(zone.at.x), t.at.y.max(zone.at.y));
        let part = rect(x, y, t.at.right().min(zone.at.right()) - x, t.at.bottom().min(zone.at.bottom()) - y);
        if found.iter().any(|f| covers(&f.at, &part)) {
            continue;
        }
        if found.len() == HEAP {
            return None;
        }
        let taken = !t.kept && !refused(t.window) && found.iter().filter(|f| f.taken).count() < MOST;
        found.push(Seen { window: t.window, at: t.at, taken });
        if covers(&t.at, &zone.at) {
            return found.iter().any(|f| f.taken).then_some(found);
        }
    }
    Some(found)
}
fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut u32 as _, 4).is_ok() && v != 0 }
}
/// Where a window is seen, without its shadow. That is what a picture of it shows.
fn place(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as _, size_of::<RECT>() as u32).ok()? };
    Some(rect(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32))
}

/// The device as those who take pictures want it.
pub(crate) fn taker(device: &ID3D11Device) -> Result<IDirect3DDevice> {
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast() }
}
/// The pictures of one window. Always the last one is kept, because the window may move without changing.
pub(crate) struct Shot {
    pub window: isize,
    pub at: Rect,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// It only says that the window is gone for as long as somebody has it.
    _item: GraphicsCaptureItem,
    size: SizeInt32,
    pub last: Option<(Direct3D11CaptureFrame, ID3D11Texture2D)>,
    /// The same few textures come again and again.
    views: Vec<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    pub since: Instant,
    /// How far apart its pictures are at least.
    every: Duration,
    /// How many have come in a row with nothing new near any edge.
    pub idle: u32,
}
impl Drop for Shot {
    fn drop(&mut self) {
        self.last = None;
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
/// What has come of a window since the last time.
pub(crate) enum News {
    None,
    /// Something has changed there, on the desktop.
    There(Vec<Rect>),
    /// Anything may have.
    All,
}
impl Shot {
    /// `tell`: that there is a new picture, or that the window has gone. It is called on threads of the system.
    pub fn new(device: &IDirect3DDevice, window: isize, at: Rect, tell: impl Fn(Order) + Clone + Send + 'static) -> Result<Shot> {
        let make = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { make.CreateForWindow(HWND(window as _))? };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let gone = tell.clone();
        // Where it was there may be another one now.
        item.Closed(&TypedEventHandler::new(move |_, _| {
            gone(Order::Moved);
            Ok(())
        }))?;
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            tell(Order::Picture);
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(false)?;
        // Without this a yellow line would go around the window. Rather no moving picture than that.
        session.SetIsBorderRequired(false)?;
        let mut s = Shot { window, at, pool, session, _item: item, size, last: None, views: vec![], since: Instant::now(), every: Duration::ZERO, idle: 0 };
        s.slow(EVERY);
        s.session.StartCapture()?;
        Ok(s)
    }
    /// At most one picture in this time. Only the newest Windows can do that; before, it stops when nobody has taken the last two.
    pub fn slow(&mut self, step: Duration) {
        // Not for every little change, but never slower than need be.
        if step != self.every && (step == EVERY || step.abs_diff(self.every) > self.every / 5) {
            self.every = step;
            let _ = self.session.SetMinUpdateInterval(TimeSpan { Duration: step.as_micros() as i64 * 10 });
        }
    }
    /// Take what has come.
    pub fn update(&mut self, device: &IDirect3DDevice) -> Result<News> {
        let mut news = News::None;
        let mut resized = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            // Older versions of Windows do not say what has changed.
            let dirty: Vec<_> = f.DirtyRegions().map(|v| v.into_iter().collect()).unwrap_or_default();
            let there = dirty.iter().map(|r| rect(r.X as f32 + self.at.x, r.Y as f32 + self.at.y, r.Width as f32, r.Height as f32));
            // Places that cannot be in its picture were meant in some other way.
            let size = f.ContentSize()?;
            let odd = dirty.iter().any(|r| r.X < 0 || r.Y < 0 || r.X + r.Width > size.Width || r.Y + r.Height > size.Height);
            news = match news {
                _ if self.last.is_none() || dirty.is_empty() || odd => News::All,
                News::None => News::There(there.collect()),
                News::There(v) => News::There(v.into_iter().chain(there).collect()),
                News::All => News::All,
            };
            if size != self.size {
                resized = Some(size);
            }
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let t: ID3D11Texture2D = unsafe { access.GetInterface()? };
            if let Some((old, _)) = self.last.replace((f, t)) {
                let _ = old.Close();
            }
        }
        if let Some(size) = resized.filter(|s| s.Width > 0 && s.Height > 0) {
            // The picture in hand is still good until the next one comes, which is soon.
            self.pool.Recreate(device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
            self.size = size;
            self.views.clear();
            news = News::All;
        }
        Ok(news)
    }
    /// The last picture, to be read from, and its size.
    fn view(&mut self, lens: &Lens) -> Result<Option<(ID3D11ShaderResourceView, (u32, u32))>> {
        let Some((_, t)) = &self.last else { return Ok(None) };
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { t.GetDesc(&mut d) };
        let size = (d.Width.min(self.size.Width as u32), d.Height.min(self.size.Height as u32));
        if let Some((_, v)) = self.views.iter().find(|v| v.0 == *t) {
            return Ok(Some((v.clone(), size)));
        }
        let v = lens.view(t)?;
        if self.views.len() > 3 {
            self.views.remove(0);
        }
        self.views.push((t.clone(), v.clone()));
        Ok(Some((v, size)))
    }
}

/// All that lives on the graphics card.
struct Card {
    name: String,
    device: ID3D11Device,
    /// The device as those who take pictures want it.
    taker: Option<IDirect3DDevice>,
    lens: Lens,
    pace: Pace,
    shots: Vec<Shot>,
    /// The desktop picture, and which one it is.
    wall: Option<(usize, ID3D11ShaderResourceView)>,
    canvases: Vec<Canvas>,
    /// How long it took to hand over the last pictures.
    handed: Duration,
}
/// Where the edge of one piece of glass is drawn.
struct Canvas {
    slot: Slot,
    size: (u32, u32),
    over: f32,
    keep: f32,
    whole: bool,
    /// None in tests, which look at the target itself.
    chain: Option<IDXGISwapChain1>,
    target: ID3D11RenderTargetView,
    /// What is behind the edge, put together.
    behind: (ID3D11Texture2D, ID3D11RenderTargetView, (u32, u32)),
    blurred: Option<lens::Scene>,
    /// The windows behind it, from the top.
    windows: Vec<Seen>,
    /// The colours it was drawn with last.
    worn: Palette,
    /// What it shows is no longer right.
    fresh: bool,
    /// Since when something has changed in a window behind it, though not here, as far as Windows says.
    doubt: Option<Instant>,
    /// How many pictures the chain has been given.
    given: u32,
    glance: Glance,
}
impl Canvas {
    fn over(scale: f32) -> f32 {
        (OVER * scale).ceil()
    }
    fn size(g: &Piece, scale: f32) -> (u32, u32) {
        let more = 2.0 * Self::over(scale);
        ((g.at.w + more).round().max(1.0) as u32, (g.at.h + more).round().max(1.0) as u32)
    }
    /// A window behind it that has just come sends its first picture in a moment.
    fn waits(&self, shots: &[Shot]) -> bool {
        self.windows.iter().any(|w| shots.iter().any(|x| x.last.is_none() && x.window == w.window))
    }
    /// Pictures for the compositor, and where to draw the next one.
    fn show(card: &Card, size: (u32, u32)) -> Result<(IDXGISwapChain1, ID3D11RenderTargetView)> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let chain = unsafe { card.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent::<IDXGIFactory2>()?.CreateSwapChainForComposition(&card.device, &desc, None)? };
        let target = card.lens.target(&unsafe { chain.GetBuffer::<ID3D11Texture2D>(0)? })?;
        Ok((chain, target))
    }
    fn new(card: &Card, g: &Piece, scene: &Scene, chain: Option<IDXGISwapChain1>, target: ID3D11RenderTargetView) -> Result<Canvas> {
        let k = scene.scale;
        let zone = scene.zone(g).at;
        let of = (zone.w as u32, zone.h as u32);
        let behind = card.lens.canvas(of.0, of.1)?;
        let wide = g.wide(k);
        // Its corners and its sides, as far as they go in. The rest may be stretched while the glass grows.
        let keep = (wide.max(g.radius) + 2.0).min((g.at.w.min(g.at.h) - 1.0) / 2.0).floor().max(0.0);
        Ok(Canvas {
            slot: g.slot,
            size: Self::size(g, k),
            over: Self::over(k),
            keep,
            whole: g.whole(k),
            chain,
            target,
            behind: (behind.clone(), card.lens.target(&behind)?, of),
            blurred: None,
            windows: vec![],
            worn: g.pal,
            fresh: true,
            doubt: None,
            given: 0,
            glance: Glance::default(),
        })
    }
}
impl Card {
    fn new(device: ID3D11Device) -> Result<Card> {
        unsafe {
            // Pictures arrive on threads of the system.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let name = smooth_platform::util::text(&device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.Description);
            let mut pace = Pace::new(&device, REST)?;
            pace.rhythm.least = EVERY;
            Ok(Card { name, taker: None, lens: Lens::new(device.clone())?, pace, device, shots: vec![], wall: None, canvases: vec![], handed: Duration::ZERO })
        }
    }
    /// See to it that these windows are taken, for each piece from the top. Returns whether anything is different.
    fn aim(&mut self, found: &[(Slot, Vec<Seen>)], to: &Sender<Order>) -> std::result::Result<bool, Taking> {
        let taker = match &self.taker {
            Some(t) => t.clone(),
            None => taker(&self.device)?,
        };
        self.taker = Some(taker.clone());
        let to = to.clone();
        let tell = move |o| drop(to.send(o));
        let mut old = std::mem::take(&mut self.shots);
        for Seen { window, at, .. } in found.iter().flat_map(|f| &f.1).filter(|w| w.taken) {
            if self.shots.iter().any(|s| s.window == *window) {
                continue;
            }
            let shot = match old.iter().position(|s| s.window == *window) {
                Some(i) => {
                    let mut s = old.remove(i);
                    s.at = *at;
                    s
                }
                None => Shot::new(&taker, *window, *at, tell.clone()).map_err(|e| if pace::lost(&self.device) { Taking::Card(e) } else { Taking::Window(*window, e) })?,
            };
            self.shots.push(shot);
        }
        let mut other = false;
        for (slot, f) in found {
            let Some(c) = self.canvases.iter_mut().find(|c| c.slot == *slot) else { continue };
            if c.windows != *f {
                c.windows.clone_from(f);
                (c.fresh, c.glance.stale) = (true, true);
            }
            other |= c.fresh;
        }
        Ok(other)
    }
    /// Draw where anything has changed. Returns which edges that were.
    fn draw(&mut self, s: &Scene) -> std::result::Result<Vec<Slot>, Taking> {
        let now = Instant::now();
        for x in &mut self.shots {
            let Some(taker) = &self.taker else { continue };
            let news = x.update(taker).map_err(|e| if pace::lost(&self.device) { Taking::Card(e) } else { Taking::Window(x.window, e) })?;
            // What happens in the middle of the glass, or beside it, is nothing to its edge.
            let changes = |z: Zone| match &news {
                News::None => false,
                News::There(v) => v.iter().any(|r| z.touches(r)),
                News::All => true,
            };
            let mut seen = false;
            let other = !matches!(news, News::None);
            for c in self.canvases.iter_mut().filter(|c| c.windows.iter().any(|w| w.window == x.window)) {
                let here = s.piece(c.slot).is_some_and(|g| changes(s.zone(g)));
                // Letters are read in the middle, too.
                c.glance.stale |= here || s.piece(c.slot).is_some_and(|g| changes(Zone { at: g.at.offset(s.origin.0 as f32, s.origin.1 as f32), hole: None }));
                (seen, c.fresh) = (seen || here, c.fresh || here);
                if other && !here {
                    c.doubt.get_or_insert(now);
                }
            }
            match news {
                News::None => {}
                _ if seen => x.idle = 0,
                _ => x.idle = x.idle.saturating_add(1),
            }
        }
        for c in &mut self.canvases {
            c.fresh |= c.doubt.take_if(|t| *t + SURE <= now).is_some();
        }
        let mut drawn = vec![];
        for i in 0..self.canvases.len() {
            let c = &self.canvases[i];
            let Some(g) = s.piece(c.slot).copied().filter(|g| c.fresh && c.size == Canvas::size(g, s.scale) && !c.waits(&self.shots)) else { continue };
            if drawn.is_empty() {
                self.pace.begin();
            }
            drawn.push(c.slot);
            self.paint(i, &g, s)?;
        }
        if !drawn.is_empty() {
            // Before they are handed over: that may have to wait for the window manager, which is no work of ours.
            self.pace.end();
            let t = Instant::now();
            for c in self.canvases.iter_mut().filter(|c| drawn.contains(&c.slot)) {
                let Some(chain) = &c.chain else { continue };
                // Windows need not put together anew what lies in the middle, once each picture of the chain has been drawn.
                let all = rect(0.0, 0.0, c.size.0 as f32, c.size.1 as f32);
                let edge = s.piece(c.slot).map_or(0.0, |g| g.wide(s.scale) + 2.0).max(c.keep);
                let hole = all.inset(c.over + edge, c.over + edge);
                let parts = bands(all, Some((hole, 0.0)).filter(|h| !c.whole && c.given >= BUFFERS && h.0.w > 8.0 && h.0.h > 8.0));
                let mut parts: Vec<RECT> =
                    parts.iter().filter(|b| b.w > 0.0 && b.h > 0.0).map(|b| RECT { left: b.x as i32, top: b.y as i32, right: b.right() as i32, bottom: b.bottom() as i32 }).collect();
                let whole = DXGI_PRESENT_PARAMETERS::default();
                let some = DXGI_PRESENT_PARAMETERS { DirtyRectsCount: parts.len() as u32, pDirtyRects: parts.as_mut_ptr(), ..Default::default() };
                // Not waiting for the screen: `Pace` sees to it that there are not too many.
                match unsafe { chain.Present1(0, DXGI_PRESENT_DO_NOT_WAIT, if parts.len() > 1 { &some } else { &whole }) } {
                    // The desktop has not shown the ones before yet. This one is drawn again in a moment, with whatever is new by then.
                    DXGI_ERROR_WAS_STILL_DRAWING => (c.fresh, c.given) = (true, 0),
                    done => {
                        done.ok()?;
                        c.given += 1;
                    }
                }
            }
            self.handed = t.elapsed();
            self.pace.handed(self.handed);
            unsafe { self.device.GetDeviceRemovedReason()? };
        }
        // Windows need not make more of them than we can use.
        let step = self.pace.rhythm.step();
        for x in &mut self.shots {
            x.slow(if x.idle > ELSEWHERE { step.max(SELDOM) } else { step });
        }
        Ok(drawn)
    }
    /// Look at what lies behind each piece of glass where that is no longer known, in two steps, so that nobody ever waits for the
    /// card. Returns what is new.
    fn glance(&mut self, s: &Scene, now: Instant) -> Result<Vec<(Slot, Rect, Pixels)>> {
        let mut seen = vec![];
        if self.canvases.is_empty() {
            return Ok(seen);
        }
        let (wall, step) = (self.wall(s)?, self.pace.rhythm.step());
        for c in &mut self.canvases {
            let Some(at) = s.piece(c.slot).map(|g| g.at) else {
                (c.glance.stale, c.glance.asked) = (false, None);
                continue;
            };
            if let Some((at, p)) = c.glance.answer(&self.lens)? {
                seen.push((c.slot, at, p));
            }
            if c.glance.next(now, step, c.waits(&self.shots)).is_some_and(|t| t.is_zero()) {
                c.glance.ask(&self.lens, &wall, s, at, &c.windows, &mut self.shots)?;
                c.glance.last = Some(now);
            }
        }
        Ok(seen)
    }
    /// The desktop picture.
    fn wall(&mut self, s: &Scene) -> Result<ID3D11ShaderResourceView> {
        let of = Arc::as_ptr(&s.wall) as usize;
        if let Some((_, w)) = self.wall.as_ref().filter(|w| w.0 == of) {
            return Ok(w.clone());
        }
        let w = self.lens.view(&self.lens.upload(s.wall.w, s.wall.h, &s.wall.bgra)?)?;
        self.wall = Some((of, w.clone()));
        Ok(w)
    }
    /// One edge.
    fn paint(&mut self, i: usize, g: &Piece, s: &Scene) -> Result<()> {
        let wall = &self.wall(s)?;
        let c = &mut self.canvases[i];
        let zone = s.zone(g);
        // On the screen, and not on the whole desktop.
        let at = zone.at.offset(-s.origin.0 as f32, -s.origin.1 as f32);
        let want = (zone.at.w as u32, zone.at.h as u32);
        if c.behind.2 != want {
            let t = self.lens.canvas(want.0, want.1)?;
            c.behind = (t.clone(), self.lens.target(&t)?, want);
        }
        put_together(&self.lens, wall, s.screen, s.origin, &zone, &c.windows, &mut self.shots, &c.behind.1)?;
        self.pace.mark("edge, putting together");
        self.lens.prepare_ring(&mut c.blurred, &c.behind.0, at, s.scale, &g.pal.cut)?;
        self.pace.mark("edge, blur");
        if std::mem::replace(&mut c.worn, g.pal).cut != g.pal.cut {
            // Another edge may be wider, and there is still the one before in all the pictures of the chain.
            c.given = 0;
        }
        (c.fresh, c.doubt) = (false, None);
        if let Some(b) = &mut c.blurred {
            b.open = c.windows.iter().any(|w| !w.taken);
            self.lens.clear(&c.target);
            let origin = (g.at.x - c.over, g.at.y - c.over);
            let pane = Pane { glass: g.at, radius: g.radius, hole: None, scale: s.scale, over: c.over };
            self.lens.ring(&c.target, origin, &pane, b, &g.pal, 1.0);
        }
        self.pace.mark("edge, optics");
        Ok(())
    }
}

/// A small picture that the card draws and the processor can read, without either waiting for the other.
pub(crate) struct Small {
    pub size: (u32, u32),
    pub to: ID3D11RenderTargetView,
    all: ID3D11Texture2D,
    copy: ID3D11Texture2D,
}
impl Small {
    pub fn new(lens: &Lens, size: (u32, u32)) -> Result<Small> {
        let all = lens.canvas(size.0, size.1)?;
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { all.GetDesc(&mut d) };
        (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut copy = None;
        unsafe { lens.device.CreateTexture2D(&d, None, Some(&mut copy))? };
        Ok(Small { size, to: lens.target(&all)?, copy: copy.ok_or_else(Error::empty)?, all })
    }
    /// It has been drawn, and somebody wants to read it.
    pub fn ask(&self, lens: &Lens) {
        unsafe {
            lens.context.CopyResource(&self.copy, &self.all);
            lens.context.Flush();
        }
    }
    /// `None` while the card is still at it, unless it is to be waited for.
    pub fn answer(&self, lens: &Lens, wait: bool) -> Result<Option<Vec<u8>>> {
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            match lens.context.Map(&self.copy, 0, D3D11_MAP_READ, if wait { 0 } else { D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32 }, Some(&mut m)) {
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                r => r?,
            }
            let line = |y| std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), self.size.0 as usize * 4);
            let px = (0..self.size.1 as usize).flat_map(line).copied().collect();
            lens.context.Unmap(&self.copy, 0);
            Ok(Some(px))
        }
    }
}

/// The points of the picture that tells whether light or dark glass suits a place, and how many the card draws for each, so that a
/// line of letters does not count for more than it is.
const DOTS: (u32, u32) = (32, 16);
const EACH: u32 = 4;
/// What is known of all that lies behind a piece of glass.
struct Glance {
    small: Option<Small>,
    /// Something has changed since it was asked for last, and when that was.
    stale: bool,
    last: Option<Instant>,
    /// Where the glass was, if an answer is still to come.
    asked: Option<Rect>,
    /// What the interface has been told.
    told: Vec<u8>,
}
impl Default for Glance {
    fn default() -> Glance {
        Glance { small: None, stale: true, last: None, asked: None, told: vec![] }
    }
}
impl Glance {
    /// How long until there is something to do. `step`: how long the card needs between two pictures. `waits`: not everything behind the
    /// glass is known yet. A window that has just come would be taken for what lies behind it.
    fn next(&self, now: Instant, step: Duration, waits: bool) -> Option<Duration> {
        match self.asked {
            Some(_) => Some(READY),
            None => (self.stale && !waits).then(|| self.last.map_or(Duration::ZERO, |t| (t + GLANCE.max(step)).saturating_duration_since(now))),
        }
    }
    /// Draw the small picture of what is behind glass at `at` on the screen.
    fn ask(&mut self, lens: &Lens, wall: &ID3D11ShaderResourceView, s: &Scene, at: Rect, windows: &[Seen], shots: &mut [Shot]) -> Result<()> {
        if self.small.is_none() {
            self.small = Some(Small::new(lens, (DOTS.0 * EACH, DOTS.1 * EACH))?);
        }
        let Some(small) = &self.small else { return Ok(()) };
        let (w, h) = (small.size.0 as f32, small.size.1 as f32);
        // How much of the screen one point stands for.
        let (kx, ky) = (at.w / w, at.h / h);
        lens.desk(wall, (s.screen.0 / kx, s.screen.1 / ky), &small.to, (at.x / kx, at.y / ky), rect(0.0, 0.0, w, h));
        for seen in windows.iter().rev() {
            let Some((shown, size, by)) = picture(lens, seen, shots)? else { continue };
            let to = |x: f32, y: f32| (((x - s.origin.0 as f32 - at.x) / kx).round(), ((y - s.origin.1 as f32 - at.y) / ky).round());
            let ((x0, y0), (x1, y1)) = (to(seen.at.x, seen.at.y), to(seen.at.x + size.0, seen.at.y + size.1));
            let (left, top) = (x0.max(0.0), y0.max(0.0));
            let part = rect(left, top, x1.min(w) - left, y1.min(h) - top);
            if part.w < 1.0 || part.h < 1.0 {
                continue;
            }
            match shown {
                Some(view) => lens.lay(&view, &small.to, (x0 as i32, y0 as i32), part, [kx * by[0], ky * by[1]]),
                None => lens.blank(&small.to, part),
            }
        }
        small.ask(lens);
        (self.stale, self.asked) = (false, Some(at));
        Ok(())
    }
    /// Where the glass was and what was behind it, once the card is done and if that is something new.
    fn answer(&mut self, lens: &Lens) -> Result<Option<(Rect, Pixels)>> {
        let (Some(at), Some(small)) = (self.asked, &self.small) else { return Ok(None) };
        let Some(px) = small.answer(lens, false)? else { return Ok(None) };
        self.asked = None;
        let Some(p) = known(&px) else { return Ok(None) };
        // A cursor that blinks is no news.
        if self.told.len() == p.bgra.len() && self.told.iter().zip(&p.bgra).all(|(a, b)| a.abs_diff(*b) < 6) {
            return Ok(None);
        }
        self.told.clone_from(&p.bgra);
        Ok(Some((at, p)))
    }
}
/// The points the card has drawn, put together to those that count. `None` where a good part of them is of something that nobody can
/// know. A small one passes for what the rest is on the whole.
fn known(px: &[u8]) -> Option<Pixels> {
    let mut dots = vec![[0u32; 4]; (DOTS.0 * DOTS.1) as usize];
    for (i, c) in px.as_chunks::<4>().0.iter().enumerate().filter(|(_, c)| c[3] > 250) {
        let (x, y) = (i as u32 % (DOTS.0 * EACH) / EACH, i as u32 / (DOTS.0 * EACH) / EACH);
        let d = &mut dots[(y * DOTS.0 + x) as usize];
        for (d, v) in d.iter_mut().zip([c[0], c[1], c[2], 1]) {
            *d += v as u32;
        }
    }
    let all = dots.iter().fold([0; 4], |a: [u32; 4], d| std::array::from_fn(|i| a[i] + d[i]));
    if (all[3] as usize) * 8 < px.len() / 4 * 7 {
        return None;
    }
    let bgra = dots.iter().flat_map(|d| {
        let d = if d[3] > 0 { d } else { &all };
        [(d[0] / d[3]) as u8, (d[1] / d[3]) as u8, (d[2] / d[3]) as u8, 255]
    });
    Some(Pixels { w: DOTS.0, h: DOTS.1, bgra: bgra.collect() })
}

/// The last picture of a window, if it is taken, the size it is shown in, and how many of its points go on one of the screen. `None`
/// for one that is not at hand.
#[allow(clippy::type_complexity)]
fn picture(lens: &Lens, w: &Seen, shots: &mut [Shot]) -> Result<Option<(Option<ID3D11ShaderResourceView>, (f32, f32), [f32; 2])>> {
    let mut shown = None;
    if w.taken {
        let Some(x) = shots.iter_mut().find(|x| x.window == w.window) else { return Ok(None) };
        shown = x.view(lens)?;
    }
    let size = shown.as_ref().map_or((w.at.w, w.at.h), |(_, of)| (of.0 as f32, of.1 as f32));
    let shown = shown.map(|s| s.0);
    // An old program that knows nothing of large screens draws a small picture, and Windows enlarges it. A few points more or
    // less are only on their way.
    if size.0 > 0.0 && size.1 > 0.0 && w.at.w > size.0 * 1.1 && w.at.h > size.1 * 1.1 && (w.at.w / size.0 - w.at.h / size.1).abs() < 0.03 {
        return Ok(Some((shown, (w.at.w, w.at.h), [size.0 / w.at.w, size.1 / w.at.h])));
    }
    Ok(Some((shown, size, [1.0; 2])))
}
/// What there is to see in a zone: the desktop picture, and the windows on it from the bottom. `screen`: its corner on the desktop and
/// its size.
#[allow(clippy::too_many_arguments)]
pub(crate) fn put_together(
    lens: &Lens,
    wall: &ID3D11ShaderResourceView,
    screen: (f32, f32),
    origin: (i32, i32),
    zone: &Zone,
    windows: &[Seen],
    shots: &mut [Shot],
    to: &ID3D11RenderTargetView,
) -> Result<()> {
    // On the screen, and not on the whole desktop.
    let at = zone.at.offset(-origin.0 as f32, -origin.1 as f32);
    let parts: Vec<Rect> = zone.bands().map(|b| b.offset(-zone.at.x, -zone.at.y)).collect();
    for b in &parts {
        lens.desk(wall, screen, to, (at.x, at.y), *b);
    }
    // From the bottom.
    for w in windows.iter().rev() {
        let Some((shown, size, by)) = picture(lens, w, shots)? else { continue };
        // What its picture shows, there.
        let is = rect((w.at.x - zone.at.x).trunc(), (w.at.y - zone.at.y).trunc(), size.0, size.1);
        for b in &parts {
            let (left, top) = (b.x.max(is.x), b.y.max(is.y));
            let part = rect(left, top, b.right().min(is.right()) - left, b.bottom().min(is.bottom()) - top);
            if part.w < 1.0 || part.h < 1.0 {
                continue;
            }
            match &shown {
                Some(view) => lens.lay(view, to, (is.x as i32, is.y as i32), part, by),
                None => lens.blank(to, part),
            }
        }
    }
    Ok(())
}

/// How well it goes: a line in `glass.log` now and then while something moves.
struct Notes {
    since: Option<Instant>,
    last: Instant,
    pictures: u32,
    /// Longest time between two pictures while something moved, and until one was handed over.
    gap: f32,
    handed: Duration,
}
impl Notes {
    fn new() -> Notes {
        Notes { since: None, last: Instant::now(), pictures: 0, gap: 0.0, handed: Duration::ZERO }
    }
    fn say(&self, s: &str) {
        pace::note("glass.log", s);
    }
    fn frame(&mut self, r: &pace::Rhythm, handed: Duration) {
        let now = Instant::now();
        let gap = (now - self.last).as_secs_f32() * 1000.0;
        self.last = now;
        if gap > 1500.0 || self.since.is_none() {
            (self.since, self.pictures, self.gap, self.handed) = (Some(now), 0, 0.0, Duration::ZERO);
            return;
        }
        self.gap = self.gap.max(gap);
        self.handed = self.handed.max(handed);
        self.pictures += 1;
        let t = self.since.map_or(0.0, |t| (now - t).as_secs_f32());
        if t > 10.0 {
            self.say(&format!(
                "edge: {:.0} pictures a second, {:.2} ms of the card each, one every {} ms at most, longest pause {:.0} ms, {:.0} ms to hand one over at most",
                self.pictures as f32 / t,
                r.work * 1000.0,
                r.step().as_millis(),
                self.gap,
                self.handed.as_secs_f32() * 1000.0
            ));
            (self.since, self.pictures, self.gap, self.handed) = (Some(now), 0, 0.0, Duration::ZERO);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_core::config::Island;
    const PANEL: Slot = Slot::Pop;
    const PILL: Slot = Slot::Bar(Island::Pill);

    fn scene() -> Scene {
        let pal = Palette { cut: smooth_core::optics::Cut::PLAIN, ..Palette::new(true, smooth_core::color::rgb(0x3080f0), 0.0) };
        let wall = Arc::new(Pixels { w: 400, h: 240, bgra: [60u8, 120, 200, 255].repeat(400 * 240) });
        let glass = vec![Piece { slot: PILL, at: rect(300.0, 420.0, 200.0, 50.0), radius: 20.0, pal }, Piece { slot: PANEL, at: rect(200.0, 40.0, 400.0, 300.0), radius: 24.0, pal }];
        Scene { origin: (0, 0), glass, scale: 1.0, wall, screen: (800.0, 480.0) }
    }
    #[test]
    fn only_what_is_near_the_edge_counts() {
        let s = scene();
        let z = s.zone(&s.glass[1]);
        assert!(z.at.x < 180.0 && z.at.right() > 620.0 && z.at.y == 0.0, "{z:?}");
        // A film in the middle of the glass, one that reaches the edge, and one far away.
        assert!(!z.touches(&rect(330.0, 150.0, 120.0, 60.0)));
        assert!(z.touches(&rect(330.0, 150.0, 260.0, 60.0)));
        assert!(!z.touches(&rect(700.0, 400.0, 50.0, 50.0)));
        // Glass that is hardly more than an edge has no hole.
        assert!(s.zone(&s.glass[0]).hole.is_none());
        // Dragged beyond the edge of the screen it still needs as much room, so nothing has to be made anew.
        let size = |x: f32, y: f32| {
            let z = s.zone(&Piece { at: rect(x, y, 400.0, 300.0), ..s.glass[1] }).at;
            assert!(z.x >= 0.0 && z.y >= 0.0 && z.right() <= 800.0 && z.bottom() <= 480.0, "{z:?}");
            (z.w, z.h)
        };
        assert_eq!(size(200.0, 100.0), size(-30.0, -8.0));
        assert_eq!(size(200.0, 100.0), size(500.0, 260.0));
        // On another screen it is somewhere else on the desktop.
        let other = Scene { origin: (-1920, 100), ..s.clone() };
        assert_eq!(other.zone(&s.glass[1]).at, z.at.offset(-1920.0, 100.0));
    }
    #[test]
    fn windows_that_cannot_be_seen_are_left_alone() {
        let s = scene();
        let z = s.zone(&s.glass[1]);
        let top = |window: isize, at: Rect| Top { window, at, kept: false };
        let full = rect(0.0, 0.0, 800.0, 480.0);
        let ids = |v: &[Top]| behind(v, &z, |w| w == 8).map(|f| f.iter().map(|w| if w.taken { w.window } else { -w.window }).collect::<Vec<_>>());
        assert_eq!(ids(&[]), Some(vec![]), "only the desktop");
        assert_eq!(ids(&[top(1, rect(700.0, 400.0, 40.0, 40.0)), top(2, full), top(3, full)]), Some(vec![2]), "one beside it, and one below another");
        // In the hole nobody sees it, and behind a larger one neither.
        let small = rect(330.0, 150.0, 100.0, 60.0);
        let half = rect(0.0, 0.0, 400.0, 480.0);
        assert_eq!(ids(&[top(1, small), top(2, half), top(3, rect(20.0, 20.0, 300.0, 300.0)), top(4, full)]), Some(vec![2, 4]));
        // One that is kept out of pictures, or could not be taken, matters only where it would be seen, and not to the others.
        let kept = |at: Rect| Top { window: 9, at, kept: true };
        assert_eq!(ids(&[kept(half), top(2, full)]), Some(vec![-9, 2]));
        assert_eq!(ids(&[top(2, full), kept(half)]), Some(vec![2]));
        assert_eq!(ids(&[top(8, half)]), Some(vec![-8]), "and the desktop beside it");
        assert_eq!(ids(&[top(2, half), top(8, full), top(3, full)]), Some(vec![2, -8]));
        assert_eq!(ids(&[top(8, full), top(3, full)]), None, "nothing but light");
        // Too many.
        let many = |n: usize| (1..=n).map(|i| top(10 + i as isize, rect(i as f32 * 12.0, 0.0, 250.0, 480.0))).collect::<Vec<Top>>();
        assert_eq!(ids(&many(MOST + 2)), Some(vec![11, 12, 13, 14, 15, -16, -17]));
        assert_eq!(ids(&many(HEAP + 1)), None);
    }
    #[test]
    fn a_window_that_never_can_be_taken_is_asked_less_and_less() {
        let (start, mut r) = (Instant::now(), Refused::default());
        assert!(r.next(start).is_none());
        let mut now = start;
        for i in 0..12 {
            r.add(7, now, REFUSED);
            let wait = r.next(now).unwrap();
            assert_eq!(wait, (REFUSED * 2u32.pow(i.min(7))).min(AGAIN_LOST));
            assert!(r.has(7) && !r.has(8) && !r.over(now));
            now += wait;
            assert!(r.over(now) && !r.has(7), "it may be tried again");
            assert!(!r.over(now) && r.next(now).is_none(), "and nobody waits for that any more");
        }
    }
    #[test]
    fn what_nobody_can_know_is_not_taken_for_dark() {
        let (w, h) = ((DOTS.0 * EACH) as usize, (DOTS.1 * EACH) as usize);
        // White, but nothing is known of so many columns on the left.
        let px = |n: usize| (0..w * h).flat_map(|i| if i % w < n { [0; 4] } else { [255; 4] }).collect::<Vec<u8>>();
        assert!(known(&px(w / 10)).is_some_and(|p| (p.w, p.h) == DOTS && p.bgra.iter().all(|v| *v == 255)));
        assert!(known(&px(w / 4)).is_none());
        // Thin letters make a page a little darker, and no part of it black.
        let page: Vec<u8> = (0..w * h).flat_map(|i| if i % 4 == 1 && i / w % 4 == 1 { [0, 0, 0, 255] } else { [255; 4] }).collect();
        assert!(known(&page).is_some_and(|p| p.bgra.iter().all(|v| *v > 230)));
    }
    /// Everything but taking windows and showing the result.
    #[test]
    fn edges_are_drawn_on_the_card() {
        let mut s = scene();
        let draw = |c: &mut Card, s: &Scene| c.draw(s).unwrap_or_else(|_| panic!("it cannot be drawn"));
        // Without a graphics card there is nothing to try.
        let Ok(mut c) = pace::device_for(0).and_then(Card::new) else { return println!("not here") };
        let outs: Vec<_> = s
            .glass
            .iter()
            .map(|g| {
                let size = Canvas::size(g, s.scale);
                let out = c.lens.canvas(size.0, size.1).unwrap();
                let canvas = Canvas::new(&c, g, &s, None, c.lens.target(&out).unwrap()).unwrap();
                c.canvases.push(canvas);
                (out, size)
            })
            .collect();
        assert_eq!(draw(&mut c, &s), [PILL, PANEL]);
        assert_eq!(draw(&mut c, &s), [], "nothing has changed");
        // All that is behind them, the middle too, and only once.
        let look = |c: &mut Card, s: &Scene| {
            let (mut seen, start) = (vec![], Instant::now());
            while c.canvases.iter().any(|c| c.glance.stale || c.glance.asked.is_some()) && start.elapsed() < Duration::from_secs(5) {
                seen.extend(c.glance(s, Instant::now()).unwrap());
                std::thread::sleep(READY);
            }
            seen
        };
        let seen = look(&mut c, &s);
        assert_eq!(seen.iter().map(|v| (v.0, v.1)).collect::<Vec<_>>(), [(PILL, s.glass[0].at), (PANEL, s.glass[1].at)]);
        assert!(seen.iter().all(|v| v.2.bgra.as_chunks::<4>().0.iter().all(|p| p.iter().zip([60u8, 120, 200, 255]).all(|(a, b)| a.abs_diff(b) < 3))));
        c.canvases[1].glance.stale = true;
        assert!(look(&mut c, &s).is_empty(), "nothing new");
        // Half of the panel is in front of something that cannot be known.
        c.canvases[1].windows = vec![Seen { window: 5, at: rect(0.0, 0.0, 400.0, 480.0), taken: false }];
        (c.canvases[1].glance.stale, c.canvases[1].glance.told) = (true, vec![]);
        assert!(look(&mut c, &s).is_empty());
        c.canvases[1].windows.clear();
        c.canvases[1].fresh = true;
        assert_eq!(draw(&mut c, &s), [PANEL], "only the panel has");
        // Something has changed that is said to be elsewhere. It is looked at in the end, once.
        c.canvases[0].doubt = Some(Instant::now());
        assert_eq!(draw(&mut c, &s), []);
        c.canvases[0].doubt = Instant::now().checked_sub(SURE);
        assert_eq!(draw(&mut c, &s), [PILL]);
        assert_eq!(draw(&mut c, &s), []);
        let (out, size) = &outs[1];
        assert_eq!(*size, (406, 306));
        let px = c.lens.read(out).unwrap();
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&px[(y * 406 + x) * 4..][..4]).unwrap();
        assert_eq!(at(203, 153), [0; 4], "Windows has the middle");
        let rim = at(203, 6);
        assert!(rim[3] == 255 && rim[0] < rim[1] && rim[1] < rim[2], "the colours of the desktop: {rim:?}");
        assert!((1..254).contains(&at(203, 18)[3]), "and it goes over into it: {:?}", at(203, 18));
        assert_eq!(at(203, 0)[3], 255, "nothing shines through where it is cut out");
        // Nothing is known of what is behind its left half: there is only light in the edge, but none of that touches the right one.
        c.canvases[1].windows = vec![Seen { window: 5, at: rect(0.0, 0.0, 400.0, 480.0), taken: false }];
        c.canvases[1].fresh = true;
        assert_eq!(draw(&mut c, &s), [PANEL]);
        let half = c.lens.read(out).unwrap();
        let there = |x: usize, y: usize| <[u8; 4]>::try_from(&half[(y * 406 + x) * 4..][..4]).unwrap();
        for x in 260..380 {
            assert_eq!(there(x, 6), at(x, 6), "{x}");
        }
        let light = smooth_core::optics::rim(400, 300, 24.0, 20.0, 1.0, &s.glass[1].pal);
        for y in [3usize, 6, 12] {
            for (a, b) in there(100, y).iter().zip(&light[((y - 3) * 400 + 97) * 4..][..4]) {
                assert!(a.abs_diff(*b) <= 2, "{y}: {:?} and {:?}", there(100, y), &light[((y - 3) * 400 + 97) * 4..][..4]);
            }
        }
        // In between it goes from one to the other, and is never darker or lighter than both.
        for x in 150..260 {
            let (a, b, v) = (there(150, 6), there(260, 6), there(x, 6));
            assert!((0..4).all(|i| v[i].saturating_add(3) >= a[i].min(b[i]) && v[i] <= a[i].max(b[i]).saturating_add(3)), "{x}: {v:?}, {a:?} to {b:?}");
        }
        c.canvases[1].windows.clear();
        // Turned light, it is drawn once more, and then rests.
        s.glass[1].pal = Palette::new(false, smooth_core::color::rgb(0x3080f0), 0.0);
        c.canvases[1].fresh = true;
        assert_eq!(draw(&mut c, &s), [PANEL]);
        assert_eq!(draw(&mut c, &s), []);
        // Grown in the meantime: these pictures no longer fit, and nothing is drawn into them.
        s.glass[1].at.w += 20.0;
        c.canvases[1].fresh = true;
        assert_eq!(draw(&mut c, &s), []);
    }
}
