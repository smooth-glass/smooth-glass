//! What is behind the bar and the open panel, as it moves. The windows there are taken as the system draws them, straight on the graphics card, put
//! together with the desktop picture, and shown through the glass by `smooth_compose::lens`. Nothing passes through the
//! processor but the orders. A window that does not change sends no pictures, and then nothing is drawn at all.
//!
//! Windows are asked for one by one and not the whole screen, so ours need not be hidden from pictures of the screen, and
//! nothing that lies in front of them can get in. If any of this does not work, the glass goes on with the looks of `jobs::behind`.
//! How much of the card all this may take is up to `pace`.
use crate::jobs::{self, Link, Msg};
use crate::overlay::SHIFT;
use crate::pace::{self, Pace};
use smooth_compose::lens::{self, Lens, Pane};
use smooth_core::color::Palette;
use smooth_core::{rect, Rect};
use smooth_platform::image::Pixels;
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

/// The two places glass can be in: the bar along the edge, and the panel that is open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Bar,
    Panel,
}
impl Part {
    pub const ALL: [Part; 2] = [Part::Bar, Part::Panel];
}
/// A piece of glass, in pixels of the screen.
#[derive(Clone, Copy, PartialEq)]
pub struct Piece {
    pub at: Rect,
    pub radius: f32,
    pub pal: Palette,
}
/// A part of the screen, in whole pixels of it, and the glass there.
#[derive(Clone, PartialEq)]
pub struct Spot {
    pub at: Rect,
    pub glass: Vec<Piece>,
}
/// What there is to show, on one screen.
#[derive(Clone)]
pub struct Scene {
    pub origin: (i32, i32),
    /// By `Part`.
    pub spots: [Option<Spot>; 2],
    pub scale: f32,
    pub eye: jobs::Lens,
    /// The desktop, of the whole screen.
    pub wall: Arc<Pixels>,
    pub screen: (f32, f32),
}
impl PartialEq for Scene {
    fn eq(&self, o: &Scene) -> bool {
        (self.origin, self.scale, self.screen) == (o.origin, o.scale, o.screen) && self.eye == o.eye && self.spots == o.spots && Arc::ptr_eq(&self.wall, &o.wall)
    }
}
impl Scene {
    fn area(&self, i: usize) -> Option<Rect> {
        self.spots[i].as_ref().map(|s| s.at.offset(self.origin.0 as f32, self.origin.1 as f32))
    }
}
/// Pictures the size of a spot, for the compositor. Made on one thread and handed to another, which DXGI allows.
pub struct Pictures(pub IDXGISwapChain1);
unsafe impl Send for Pictures {}
pub enum State {
    /// From now on they show what is behind the glass there.
    On(Pictures, Rect),
    /// Only the desktop is.
    Nothing,
    /// Something is that cannot be taken.
    Cannot,
}
enum Order {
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
            Work { link, monitor, to: again, from, scene: None, card: None, told: [Told::No; 2], blocked: None, refused: vec![], notes: Notes::new() }.run();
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
/// How long to follow a window by its place after it was heard to move, and how often.
const FOLLOW: Duration = Duration::from_millis(250);
const STEP: Duration = Duration::from_millis(16);
/// More windows than this, one over the other, are not worth it.
const MOST: usize = 5;
/// The card rests this many times as long as it works for us.
const REST: u32 = 5;
/// As many pictures as the window sends, up to the sixty a second of most screens. With any longer step than theirs a film falls out
/// of time: at 33 ms, one with 25 pictures a second was seen with 17, unevenly. A little less than theirs, or some would come too
/// early by a hair. A card that takes long over them still gets its rest (`Rhythm::step`), and what stands still costs nothing.
const EVERY: Duration = Duration::from_millis(13);
/// The pictures go on this far around the glass, in units of the interface: the compositor cuts it out, and while a piece is raised or
/// grows, that is always a moment ahead of the picture.
const OVER: f32 = 3.0;
/// How often the rest of the program learns what is behind the glass, to choose its colours by.
const SAMPLE: Duration = Duration::from_millis(700);

/// What was said last about a spot.
#[derive(Clone, Copy, PartialEq)]
enum Told {
    No,
    On(Rect),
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
    told: [Told; 2],
    /// Not again before then: it did not work.
    blocked: Option<Instant>,
    /// Windows that cannot be taken, and until when not to try again.
    refused: Vec<(isize, Instant)>,
    notes: Notes,
}
impl Work {
    fn run(&mut self) {
        let mut follow: Option<Instant> = None;
        let (mut list_again, mut pending) = (true, false);
        let mut unused: Option<Instant> = None;
        loop {
            let now = Instant::now();
            // Whatever is to be listed anew has to wait for nobody.
            let at_once = (list_again && self.scene.is_some() && self.blocked.is_none()).then_some(Duration::ZERO);
            let mut waits = vec![
                at_once,
                follow.map(|_| STEP),
                unused.map(|t| t.saturating_duration_since(now)),
                self.blocked.map(|t| t.saturating_duration_since(now)),
                self.refused.iter().map(|r| r.1.saturating_duration_since(now)).min(),
            ];
            if let Some(c) = self.card.as_mut().filter(|c| !c.shots.is_empty()) {
                waits.push(pending.then(|| c.pace.wait(now).unwrap_or_default()));
                waits.push(c.sample_in(now));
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
                        list_again |= self.scene.as_ref().is_none_or(|o| [0, 1].iter().any(|i| o.area(*i) != s.area(*i)));
                        for i in [0, 1] {
                            // Elsewhere, even if it is back by the end of this round: the interface has let go of the pictures.
                            if self.scene.as_ref().is_some_and(|o| o.area(i) != s.area(i)) {
                                self.told[i] = Told::No;
                            }
                        }
                        self.scene = Some(*s);
                        if let Some(c) = &mut self.card {
                            c.all_fresh();
                        }
                        pending = true;
                    }
                    Order::Moved => {
                        list_again = true;
                        follow = Some(now + FOLLOW);
                    }
                    Order::Picture => pending = true,
                    Order::End => return,
                }
            }
            follow = follow.filter(|t| *t > now);
            // One that never sends anything must not keep the others from being seen.
            let silent = self.card.iter().flat_map(|c| &c.shots).filter(|s| s.last.is_none() && now >= s.since + FIRST).map(|s| s.window);
            let silent: Vec<_> = silent.collect();
            for h in silent {
                self.notes.say("a window sends no pictures");
                self.refused.push((h, now + REFUSED));
                list_again = true;
            }
            if unused.is_some_and(|t| t <= now) {
                (self.card, unused) = (None, None);
            }
            let before = self.refused.len();
            self.refused.retain(|r| r.1 > now);
            list_again |= self.refused.len() < before;
            if self.blocked.is_some_and(|t| t <= now) {
                (self.blocked, list_again) = (None, true);
            }
            let Some(scene) = self.scene.clone() else { continue };
            for i in [0, 1] {
                if scene.spots[i].is_none() {
                    self.told[i] = Told::No;
                    if let Some(c) = &mut self.card {
                        c.canvases[i] = None;
                    }
                }
            }
            if self.blocked.is_some() {
                self.say(0, Told::Cannot);
                self.say(1, Told::Cannot);
                continue;
            }
            if list_again || follow.is_some() {
                list_again = false;
                let mut found: [Vec<(isize, Rect)>; 2] = Default::default();
                for (i, f) in found.iter_mut().enumerate() {
                    let refused = |v: &Vec<(isize, Rect)>| v.iter().any(|w| self.refused.iter().any(|r| r.0 == w.0));
                    match scene.area(i).map(|a| windows_at(a).filter(|v| !refused(v))) {
                        Some(Some(v)) if !v.is_empty() => *f = v,
                        Some(Some(_)) => self.say(i, Told::Nothing),
                        Some(None) => self.say(i, Told::Cannot),
                        None => {}
                    }
                }
                if found.iter().all(|f| f.is_empty()) {
                    if let Some(c) = &mut self.card {
                        c.shots.clear();
                        c.canvases = [None, None];
                        unused = unused.or(Some(now + IDLE));
                    }
                    pending = false;
                } else {
                    unused = None;
                    match self.take(&scene, &found) {
                        Ok(moved) => pending |= moved,
                        // One that has just been closed, or one Windows keeps to itself. The others are no worse for it.
                        Err(Taking::Window(h, e)) => {
                            self.notes.say(&format!("a window cannot be taken: {e}"));
                            self.refused.push((h, now + REFUSED));
                            list_again = true;
                            continue;
                        }
                        Err(Taking::Card(e)) if self.fail("take", &e) => return,
                        Err(_) => continue,
                    }
                }
            }
            let Some(card) = self.card.as_mut().filter(|c| !c.shots.is_empty()) else { continue };
            if pending && card.pace.wait(now).is_none() {
                pending = false;
                match card.draw(&scene) {
                    Ok(drawn) => {
                        pending = card.canvases.iter().flatten().any(|c| c.fresh && c.colours.iter().any(|v| v.1.is_some()));
                        if drawn != [false; 2] {
                            self.notes.frame(&card.pace.rhythm);
                        }
                        for i in [0, 1] {
                            if drawn[i] {
                                self.say(i, Told::On(scene.spots[i].as_ref().unwrap().at));
                            }
                        }
                    }
                    Err(e) => {
                        if self.fail("draw", &e) {
                            return;
                        }
                        continue;
                    }
                }
            }
            let Some(card) = self.card.as_mut() else { continue };
            for i in [0, 1] {
                if let Some((px, at)) = card.sample(i, Instant::now()) {
                    self.link.send(Msg::Sampled(self.monitor, Part::ALL[i], scene.eye.scenery(Arc::new(px), at)));
                }
            }
        }
    }
    /// Tell the interface, once.
    fn say(&mut self, i: usize, t: Told) {
        if self.told[i] == t || self.scene.as_ref().is_none_or(|s| s.spots[i].is_none()) {
            return;
        }
        let state = match t {
            Told::No => return,
            Told::Nothing => State::Nothing,
            Told::Cannot => State::Cannot,
            Told::On(at) => match self.card.as_ref().and_then(|c| c.canvases[i].as_ref()?.chain.clone()) {
                Some(c) => State::On(Pictures(c), at),
                None => return,
            },
        };
        self.told[i] = t;
        if !matches!(t, Told::On(_)) {
            if let Some(c) = &mut self.card {
                c.canvases[i] = None;
            }
        }
        self.link.send(Msg::Live(self.monitor, Part::ALL[i], state));
    }
    /// Returns whether that changes the picture.
    fn take(&mut self, scene: &Scene, found: &[Vec<(isize, Rect)>; 2]) -> std::result::Result<bool, Taking> {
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
        for i in [0, 1] {
            let Some(spot) = scene.spots[i].as_ref().filter(|_| !found[i].is_empty()) else {
                card.canvases[i] = None;
                continue;
            };
            let size = (spot.at.w as u32, spot.at.h as u32);
            if card.canvases[i].as_ref().is_none_or(|c| c.size != size) {
                let mut c = Canvas::new(card, size)?;
                c.show(card)?;
                card.canvases[i] = Some(c);
                self.told[i] = Told::No;
            }
        }
        card.aim(found, &self.to)
    }
    /// Returns whether to give up for good.
    fn fail(&mut self, what: &str, e: &Error) -> bool {
        let lost = self.card.as_ref().is_some_and(|c| pace::lost(&c.device));
        self.notes.say(&format!("{what}: {e}{}", if lost { ", the graphics driver was started again" } else { "" }));
        self.card = None;
        if lost {
            self.link.send(Msg::CardLost);
            return true;
        }
        self.blocked = Some(Instant::now() + Duration::from_secs(30));
        self.say(0, Told::Cannot);
        self.say(1, Told::Cannot);
        false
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
/// How long to leave a window alone that could not be taken, and how long to wait for the first picture of one.
const REFUSED: Duration = Duration::from_secs(5);
const FIRST: Duration = Duration::from_millis(800);

/// The windows in a part of the desktop, from the top, down to the first that covers all of it. `None` if one of them does not
/// want to be seen, or if there are too many.
pub(crate) fn windows_at(area: Rect) -> Option<Vec<(isize, Rect)>> {
    struct Find {
        area: Rect,
        own: u32,
        found: Vec<(isize, Rect)>,
        fine: bool,
    }
    unsafe extern "system" fn each(h: HWND, p: LPARAM) -> BOOL {
        unsafe {
            let f = &mut *(p.0 as *mut Find);
            let mut own = 0;
            GetWindowThreadProcessId(h, Some(&mut own));
            if own == f.own || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || cloaked(h) {
                return true.into();
            }
            let style = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            // Nothing can be seen of the ones that let every click through, or hardly anything.
            if style.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT) {
                return true.into();
            }
            let mut name = [0u16; 32];
            let n = GetClassNameW(h, &mut name) as usize;
            // The desktop. Its picture is known.
            if matches!(String::from_utf16_lossy(&name[..n]).as_str(), "Progman" | "WorkerW") {
                return true.into();
            }
            let Some(r) = place(h) else { return true.into() };
            let a = f.area;
            if r.w < 2.0 || r.h < 2.0 || r.x >= a.right() || r.right() <= a.x || r.y >= a.bottom() || r.bottom() <= a.y {
                return true.into();
            }
            let mut kept = 0;
            if f.found.len() == MOST || (GetWindowDisplayAffinity(h, &mut kept).is_ok() && kept != 0) {
                f.fine = false;
                return false.into();
            }
            f.found.push((h.0 as isize, r));
            let all = r.x <= a.x && r.y <= a.y && r.right() >= a.right() && r.bottom() >= a.bottom();
            (!all).into()
        }
    }
    let mut f = Find { area, own: std::process::id(), found: vec![], fine: true };
    unsafe {
        // It fails when we stop early, which is fine.
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.fine.then_some(f.found)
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

/// The pictures of one window. Always the last one is kept, because the window may move without changing.
struct Shot {
    window: isize,
    at: Rect,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    last: Option<(Direct3D11CaptureFrame, ID3D11Texture2D)>,
    since: Instant,
    /// How far apart its pictures are at least.
    every: Duration,
}
impl Drop for Shot {
    fn drop(&mut self) {
        self.last = None;
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
impl Shot {
    fn new(device: &IDirect3DDevice, window: isize, at: Rect, to: &Sender<Order>) -> Result<Shot> {
        let make = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { make.CreateForWindow(HWND(window as _))? };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let to = to.clone();
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = to.send(Order::Picture);
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(false)?;
        // Without this a yellow line would go around the window. Rather no moving picture than that.
        session.SetIsBorderRequired(false)?;
        let mut s = Shot { window, at, pool, session, size, last: None, since: Instant::now(), every: Duration::ZERO };
        s.slow(EVERY);
        s.session.StartCapture()?;
        Ok(s)
    }
    /// At most one picture in this time. Only the newest Windows can do that; before, it stops when nobody has taken the last two.
    fn slow(&mut self, step: Duration) {
        if step > self.every.mul_f32(1.5) || step < self.every.mul_f32(0.6) {
            self.every = step;
            let _ = self.session.SetMinUpdateInterval(TimeSpan { Duration: step.as_micros() as i64 * 10 });
        }
    }
    /// Take what has come. Returns which of the areas it changes.
    fn update(&mut self, device: &IDirect3DDevice, areas: [Option<Rect>; 2]) -> Result<[bool; 2]> {
        let mut changed = [false; 2];
        let mut resized = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            // Older versions of Windows do not say what has changed.
            let dirty: Option<Vec<_>> = f.DirtyRegions().ok().map(|v| v.into_iter().collect()).filter(|v: &Vec<_>| !v.is_empty());
            for (c, area) in changed.iter_mut().zip(areas) {
                let Some(part) = area.map(|a| a.offset(-self.at.x, -self.at.y)) else { continue };
                let touched = |r: &windows::Graphics::RectInt32| {
                    let (x, y) = (r.X as f32, r.Y as f32);
                    x < part.right() && x + r.Width as f32 > part.x && y < part.bottom() && y + r.Height as f32 > part.y
                };
                *c |= self.last.is_none() || dirty.as_ref().is_none_or(|v| v.iter().any(touched));
            }
            let size = f.ContentSize()?;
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
            changed = [true; 2];
        }
        Ok(changed)
    }
}

/// All that lives on the graphics card.
struct Card {
    name: String,
    device: ID3D11Device,
    cx: ID3D11DeviceContext,
    /// The device as those who take pictures want it.
    taker: Option<IDirect3DDevice>,
    lens: Lens,
    pace: Pace,
    shots: Vec<Shot>,
    /// By `Part`.
    canvases: [Option<Canvas>; 2],
}
type Worn = (Palette, Option<(Palette, Instant)>);
/// Where the glass of one spot is drawn.
struct Canvas {
    size: (u32, u32),
    chain: Option<IDXGISwapChain1>,
    target: Option<ID3D11RenderTargetView>,
    /// The desktop there, and what is behind the glass put together.
    wall: ID3D11Texture2D,
    wall_of: Option<(usize, Rect)>,
    behind: ID3D11Texture2D,
    behind_to: ID3D11RenderTargetView,
    blurred: Option<lens::Scene>,
    /// The windows behind it, from the top.
    windows: Vec<(isize, Rect)>,
    /// The colours each piece of glass was drawn with last, and the ones it is losing, since when.
    colours: Vec<Worn>,
    /// Where the glass was in the last pictures, and for how many it has been there.
    places: Vec<Rect>,
    steady: u32,
    /// What it shows is no longer right.
    fresh: bool,
    /// It has a new picture that has not been sampled, the last sample, and one that is on its way to memory.
    unseen: bool,
    sampled: Option<Instant>,
    coming: Option<(ID3D11Texture2D, Rect)>,
}
impl Canvas {
    fn new(card: &Card, size: (u32, u32)) -> Result<Canvas> {
        let one = || card.lens.canvas(size.0, size.1);
        let behind = one()?;
        Ok(Canvas {
            size,
            chain: None,
            target: None,
            wall: one()?,
            wall_of: None,
            behind_to: card.lens.target(&behind)?,
            behind,
            blurred: None,
            windows: vec![],
            colours: vec![],
            places: vec![],
            steady: 0,
            fresh: true,
            unseen: false,
            sampled: None,
            coming: None,
        })
    }
    /// Glass that turns light or dark does so by and by. Returns the old colours of each piece while they are still seen, and
    /// how far the new ones have come.
    fn turn(&mut self, glass: &[Piece], now: Instant) -> Vec<Option<(Palette, f32)>> {
        if self.colours.len() != glass.len() {
            self.colours = glass.iter().map(|g| (g.pal, None)).collect();
        }
        let one = |((last, old), g): (&mut Worn, &Piece)| {
            if last.dark != g.pal.dark {
                *old = Some((*last, now));
            }
            *last = g.pal;
            let part = old.map_or(1.0, |o| (now - o.1).as_secs_f32() / SHIFT.as_secs_f32());
            *old = old.filter(|_| part < 1.0);
            old.map(|o| (o.0, part * part * (3.0 - 2.0 * part)))
        };
        self.colours.iter_mut().zip(glass).map(one).collect()
    }
    /// Draw for the compositor.
    fn show(&mut self, card: &Card) -> Result<()> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: self.size.0,
            Height: self.size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        unsafe {
            let chain = card.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent::<IDXGIFactory2>()?.CreateSwapChainForComposition(&card.device, &desc, None)?;
            self.target = Some(card.lens.target(&chain.GetBuffer::<ID3D11Texture2D>(0)?)?);
            self.chain = Some(chain);
        }
        Ok(())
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
            let cx = device.GetImmediateContext()?;
            Ok(Card { name, cx, taker: None, lens: Lens::new(device.clone())?, pace, device, shots: vec![], canvases: [None, None] })
        }
    }
    fn all_fresh(&mut self) {
        self.canvases.iter_mut().flatten().for_each(|c| c.fresh = true);
    }
    /// See to it that these windows are taken, for each spot from the top. Returns whether anything is different.
    fn aim(&mut self, found: &[Vec<(isize, Rect)>; 2], to: &Sender<Order>) -> std::result::Result<bool, Taking> {
        let taker = match &self.taker {
            Some(t) => t.clone(),
            None => unsafe { CreateDirect3D11DeviceFromDXGIDevice(&self.device.cast::<IDXGIDevice>()?).and_then(|d| d.cast())? },
        };
        self.taker = Some(taker.clone());
        let mut old = std::mem::take(&mut self.shots);
        for (window, at) in found.iter().flatten() {
            if self.shots.iter().any(|s| s.window == *window) {
                continue;
            }
            let shot = match old.iter().position(|s| s.window == *window) {
                Some(i) => {
                    let mut s = old.remove(i);
                    s.at = *at;
                    s
                }
                None => Shot::new(&taker, *window, *at, to).map_err(|e| if crate::pace::lost(&self.device) { Taking::Card(e) } else { Taking::Window(*window, e) })?,
            };
            self.shots.push(shot);
        }
        let mut other = false;
        for (c, f) in self.canvases.iter_mut().zip(found) {
            let Some(c) = c else { continue };
            if c.windows != *f {
                c.windows.clone_from(f);
                (c.fresh, other) = (true, true);
            }
        }
        Ok(other)
    }
    /// Draw where anything has changed. Returns where that was.
    fn draw(&mut self, s: &Scene) -> Result<[bool; 2]> {
        let areas = [s.area(0), s.area(1)];
        // What happens between the islands, or far above them, is nothing to the glass.
        let near = [0, 1].map(|i| {
            let spot = s.spots[i].as_ref()?;
            let (x, y) = spot.glass.iter().fold((f32::MAX, f32::MAX), |a, g| (a.0.min(g.at.x), a.1.min(g.at.y)));
            let (r, b) = spot.glass.iter().fold((0.0, 0.0), |a: (f32, f32), g| (a.0.max(g.at.right()), a.1.max(g.at.bottom())));
            let more = s.eye.blur * 2.0 + 24.0 * s.scale;
            Some(rect(x, y, r - x, b - y).inset(-more, -more).offset(s.origin.0 as f32, s.origin.1 as f32))
        });
        for (x, t) in self.shots.iter_mut().zip(self.taker.iter().cycle()) {
            for (c, changed) in self.canvases.iter_mut().zip(x.update(t, near)?) {
                if let Some(c) = c {
                    c.fresh |= changed && c.windows.iter().any(|w| w.0 == x.window);
                }
            }
        }
        let mut drawn = [false; 2];
        for i in [0, 1] {
            let (Some(c), Some(spot), Some(area)) = (&mut self.canvases[i], &s.spots[i], areas[i]) else { continue };
            // One that has just come sends its first picture in a moment.
            if !c.fresh || self.shots.iter().any(|x| x.last.is_none() && c.windows.iter().any(|w| w.0 == x.window)) {
                continue;
            }
            let turns = c.turn(&spot.glass, Instant::now());
            // Then there is another picture to come.
            c.fresh = turns.iter().any(|t| t.is_some());
            if drawn == [false; 2] {
                self.pace.begin();
            }
            drawn[i] = true;
            unsafe {
                let of = (Arc::as_ptr(&s.wall) as usize, spot.at);
                if c.wall_of != Some(of) {
                    let px = part(&s.wall, s.screen, spot.at, c.size);
                    self.cx.UpdateSubresource(&c.wall, 0, None, px.as_ptr() as _, c.size.0 * 4, 0);
                    c.wall_of = Some(of);
                }
                self.cx.CopyResource(&c.behind, &c.wall);
                // From the bottom.
                for w in c.windows.iter().rev() {
                    let Some(x) = self.shots.iter().find(|x| x.window == w.0) else { continue };
                    let Some((_, t)) = &x.last else { continue };
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    t.GetDesc(&mut d);
                    let Some((from, to)) = overlap(x.at, area, (d.Width.min(x.size.Width as u32), d.Height.min(x.size.Height as u32))) else { continue };
                    let at = (to.0 as i32 - from.left as i32, to.1 as i32 - from.top as i32);
                    if self.lens.lay(t, &c.behind_to, at, (to.0, to.1, from.right - from.left, from.bottom - from.top)).is_err() {
                        self.cx.CopySubresourceRegion(&c.behind, 0, to.0, to.1, 0, t, 0, Some(&from));
                    }
                }
                self.pace.mark(PARTS[i][0]);
                self.lens.prepare(&mut c.blurred, &c.behind, spot.at, s.eye.blur)?;
                self.pace.mark(PARTS[i][1]);
                if let (Some(b), Some(target)) = (&c.blurred, &c.target) {
                    self.lens.clear(target);
                    for (g, old) in spot.glass.iter().zip(turns) {
                        let (origin, pane) = ((spot.at.x, spot.at.y), Pane { glass: g.at, radius: g.radius, hole: None, scale: s.scale, over: OVER * s.scale });
                        if let Some((pal, _)) = &old {
                            self.lens.glass(target, origin, &pane, b, pal);
                        }
                        self.lens.glass_at(target, origin, &pane, b, &g.pal, old.map_or(1.0, |o| o.1));
                    }
                }
                self.pace.mark(PARTS[i][2]);
                c.unseen = true;
            }
        }
        if drawn == [false; 2] {
            // Something moves, but not behind the glass. Taking its pictures is work, too.
            self.pace.skip();
        } else {
            // Before they are handed over: that may have to wait for the window manager, which is no work of ours.
            self.pace.end();
            for i in [0, 1].into_iter().filter(|i| drawn[*i]) {
                let (Some(c), Some(spot)) = (&mut self.canvases[i], &s.spots[i]) else { continue };
                let Some(chain) = &c.chain else { continue };
                // Only where the glass is, once both pictures of the chain have it in the same places: then Windows need not
                // put together anew what lies between the pieces.
                let places: Vec<_> = spot.glass.iter().map(|g| g.at).collect();
                c.steady = if c.places == places { c.steady + 1 } else { 0 };
                c.places = places;
                let more = -(OVER * s.scale).ceil() - 2.0;
                let part = |r: &Rect| within(r.offset(-spot.at.x, -spot.at.y).inset(more, more), c.size);
                let mut parts: Vec<RECT> = if c.steady < 2 { vec![] } else { c.places.iter().filter_map(part).collect() };
                let how = DXGI_PRESENT_PARAMETERS { DirtyRectsCount: parts.len() as u32, pDirtyRects: parts.as_mut_ptr(), ..Default::default() };
                // Not waiting for the screen: `Pace` sees to it that there are not too many.
                unsafe { chain.Present1(0, DXGI_PRESENT(0), &how).ok()? };
            }
            unsafe { self.device.GetDeviceRemovedReason()? };
        }
        // Windows need not make more of them than we can use.
        let step = self.pace.rhythm.step();
        for x in &mut self.shots {
            x.slow(step);
        }
        Ok(drawn)
    }
    /// When to ask for the next sample, or whether one has come.
    fn sample_in(&self, now: Instant) -> Option<Duration> {
        let one = |c: &Canvas| match (&c.coming, c.unseen) {
            (Some(_), _) => Some(STEP),
            (None, true) => Some(c.sampled.map_or(Duration::ZERO, |t| (t + SAMPLE).saturating_duration_since(now))),
            _ => None,
        };
        self.canvases.iter().flatten().filter_map(one).min()
    }
    /// A small picture of what is behind the glass, now and then. It is fetched without ever waiting for the card.
    fn sample(&mut self, i: usize, now: Instant) -> Option<(Pixels, Rect)> {
        let c = self.canvases[i].as_mut()?;
        if c.coming.is_none() && c.unseen && c.sampled.is_none_or(|t| now >= t + SAMPLE) {
            let b = c.blurred.as_ref()?;
            (c.unseen, c.sampled) = (false, Some(now));
            c.coming = self.lens.fetch(b).ok().map(|t| (t, b.at));
            return None;
        }
        let (t, at) = c.coming.as_ref()?;
        let got = self.lens.fetched(t);
        if got.is_none() && c.sampled.is_some_and(|t| now > t + SAMPLE * 3) {
            // Something is wrong, and the next picture will say what.
            c.coming = None;
            return None;
        }
        let ((w, h, bgra), at) = (got?, *at);
        c.coming = None;
        Some((Pixels { w, h, bgra }, at))
    }
}
/// What the parts of a picture are called in the notes, by `Part`.
const PARTS: [[&str; 3]; 2] = [["bar, putting together", "bar, blur", "bar, optics"], ["panel, putting together", "panel, blur", "panel, optics"]];
/// The whole points of a target that a place touches.
fn within(r: Rect, (w, h): (u32, u32)) -> Option<RECT> {
    let (left, top) = ((r.x.floor() as i32).max(0), (r.y.floor() as i32).max(0));
    let (right, bottom) = ((r.right().ceil() as i32).min(w as i32), (r.bottom().ceil() as i32).min(h as i32));
    (left < right && top < bottom).then_some(RECT { left, top, right, bottom })
}
/// Which part of the picture of a window at `window` belongs into `area`, and where. Both on the desktop.
pub(crate) fn overlap(window: Rect, area: Rect, (w, h): (u32, u32)) -> Option<(D3D11_BOX, (u32, u32))> {
    let (wx, wy, ax, ay) = (window.x as i32, window.y as i32, area.x as i32, area.y as i32);
    let (left, top) = ((ax - wx).max(0), (ay - wy).max(0));
    let (right, bottom) = ((ax + area.w as i32 - wx).min(w as i32), (ay + area.h as i32 - wy).min(h as i32));
    (left < right && top < bottom)
        .then(|| (D3D11_BOX { left: left as u32, top: top as u32, front: 0, right: right as u32, bottom: bottom as u32, back: 1 }, ((wx + left - ax) as u32, (wy + top - ay) as u32)))
}
/// A part of the desktop picture in the pixels of the screen, which has more of them.
fn part(p: &Pixels, screen: (f32, f32), at: Rect, (w, h): (u32, u32)) -> Vec<u8> {
    let (kx, ky) = (p.w as f32 / screen.0, p.h as f32 / screen.1);
    let place = |v: f32, max: u32| {
        let v = v.clamp(0.0, max as f32 - 1.0);
        (v as usize, (v as usize + 1).min(max as usize - 1), v.fract())
    };
    let across: Vec<_> = (0..w).map(|x| place((at.x + x as f32 + 0.5) * kx - 0.5, p.w)).collect();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let (y0, y1, fy) = place((at.y + y as f32 + 0.5) * ky - 0.5, p.h);
        for (x0, x1, fx) in &across {
            for c in 0..4 {
                let v = |x: usize, y: usize| p.bgra[(y * p.w as usize + x) * 4 + c] as f32;
                let (a, b) = (v(*x0, y0) + (v(*x1, y0) - v(*x0, y0)) * fx, v(*x0, y1) + (v(*x1, y1) - v(*x0, y1)) * fx);
                out.push((a + (b - a) * fy).round() as u8);
            }
        }
    }
    out
}

/// How well it goes: a line in `glass.log` now and then while something moves.
struct Notes {
    since: Option<Instant>,
    last: Instant,
    pictures: u32,
    /// Longest time between two pictures while something moved.
    gap: f32,
}
impl Notes {
    fn new() -> Notes {
        Notes { since: None, last: Instant::now(), pictures: 0, gap: 0.0 }
    }
    fn say(&self, s: &str) {
        pace::note("glass.log", s);
    }
    fn frame(&mut self, r: &pace::Rhythm) {
        let now = Instant::now();
        let gap = (now - self.last).as_secs_f32() * 1000.0;
        self.last = now;
        if gap > 1500.0 || self.since.is_none() {
            (self.since, self.pictures, self.gap) = (Some(now), 0, 0.0);
            return;
        }
        self.gap = self.gap.max(gap);
        self.pictures += 1;
        let t = self.since.map_or(0.0, |t| (now - t).as_secs_f32());
        if t > 10.0 {
            self.say(&format!(
                "{:.0} pictures a second, {:.2} ms of the card each, one every {} ms at most, longest pause {:.0} ms",
                self.pictures as f32 / t,
                r.work * 1000.0,
                r.step().as_millis(),
                self.gap
            ));
            (self.since, self.pictures, self.gap) = (Some(now), 0, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_go_where_they_are_seen() {
        let area = rect(0.0, 1300.0, 2560.0, 140.0);
        // Covers all of it.
        let (from, to) = overlap(rect(0.0, 0.0, 2560.0, 1440.0), area, (2560, 1440)).unwrap();
        assert_eq!((from.left, from.top, from.right, from.bottom, to), (0, 1300, 2560, 1440, (0, 0)));
        // Reaches in from above, and over the left side of the screen.
        let (from, to) = overlap(rect(-100.0, 1000.0, 500.0, 350.0), area, (500, 350)).unwrap();
        assert_eq!((from.left, from.top, from.right, from.bottom, to), (100, 300, 500, 350, (0, 0)));
        // Its picture is still smaller than it is.
        let (from, to) = overlap(rect(300.0, 1350.0, 500.0, 350.0), area, (200, 60)).unwrap();
        assert_eq!((from.left, from.top, from.right, from.bottom, to), (0, 0, 200, 60, (300, 50)));
        assert!(overlap(rect(0.0, 0.0, 800.0, 600.0), area, (800, 600)).is_none());
    }
    /// Everything but taking windows and showing the result.
    #[test]
    fn bar_and_panel_are_drawn_on_the_card() {
        let bar = rect(0.0, 340.0, 800.0, 140.0);
        let panel = rect(200.0, 20.0, 400.0, 300.0);
        let wall = Arc::new(Pixels { w: 400, h: 240, bgra: [60u8, 120, 200, 255].repeat(400 * 240) });
        let pal = Palette::new(true, smooth_core::color::rgb(0x3080f0), 0.0);
        let piece = |x: f32| Piece { at: rect(x, 410.0, 200.0, 50.0), radius: 20.0, pal };
        let eye = jobs::Lens { blur: 17.0, pals: [pal, pal], dark: true, adapt: true };
        let glass = Piece { at: panel.inset(40.0, 40.0), radius: 24.0, pal };
        let spots = [Some(Spot { at: bar, glass: vec![piece(100.0), piece(500.0)] }), Some(Spot { at: panel, glass: vec![glass] })];
        let s = Scene { origin: (0, 0), spots, scale: 1.0, eye, wall, screen: (800.0, 480.0) };
        // Without a graphics card there is nothing to try.
        let Ok(mut c) = pace::device_for(0).and_then(Card::new) else { return println!("not here") };
        c.canvases = [Some(Canvas::new(&c, (800, 140)).unwrap()), Some(Canvas::new(&c, (400, 300)).unwrap())];
        let outs = [c.lens.canvas(800, 140).unwrap(), c.lens.canvas(400, 300).unwrap()];
        for (o, k) in outs.iter().zip(&mut c.canvases) {
            k.as_mut().unwrap().target = Some(c.lens.target(o).unwrap());
        }
        assert_eq!(c.draw(&s).unwrap(), [true, true]);
        assert_eq!(c.draw(&s).unwrap(), [false, false], "nothing has changed");
        c.canvases[1].as_mut().unwrap().fresh = true;
        assert_eq!(c.draw(&s).unwrap(), [false, true], "only the panel has");
        let px = c.lens.read(&outs[0]).unwrap();
        let a = |x: usize, y: usize| px[(y * 800 + x) * 4 + 3];
        let mid = &px[(95 * 800 + 200) * 4..][..3];
        assert!(mid[0] < mid[1] && mid[1] < mid[2], "the colours of the desktop: {mid:?}");
        assert_eq!((a(200, 95), a(600, 95), a(400, 95), a(200, 40)), (255, 255, 0, 0));
        let px = c.lens.read(&outs[1]).unwrap();
        assert_eq!((px[(150 * 400 + 200) * 4 + 3], px[(10 * 400 + 10) * 4 + 3]), (255, 0));
        // Turned light, the panel goes there in steps, and then rests.
        let mut light = s.clone();
        light.spots[1].as_mut().unwrap().glass[0].pal = Palette::new(false, smooth_core::color::rgb(0x3080f0), 0.0);
        c.all_fresh();
        assert_eq!(c.draw(&light).unwrap(), [true, true]);
        assert_eq!(c.draw(&light).unwrap(), [false, true], "on its way");
        std::thread::sleep(SHIFT);
        assert_eq!(c.draw(&light).unwrap(), [false, true], "the last step");
        assert_eq!(c.draw(&light).unwrap(), [false, false]);
        // What is behind comes back small, without anybody waiting for it.
        let mut now = Instant::now();
        assert!(c.sample(1, now).is_none());
        let (p, at) = (0..200)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(5));
                c.sample(1, now)
            })
            .expect("a sample");
        assert_eq!((p.w, p.h, at), (200, 150, panel));
        assert!(p.bgra[0].abs_diff(60) <= 2 && p.bgra[2].abs_diff(200) <= 2);
        assert!(c.canvases[1].as_ref().unwrap().coming.is_none());
        now += SAMPLE * 2;
        assert!(c.sample(1, now).is_none() && c.canvases[1].as_ref().unwrap().coming.is_none(), "nothing new to see");
    }
    #[test]
    fn the_desktop_keeps_its_place() {
        // Twice as wide as high, brighter to the right.
        let p = Pixels { w: 20, h: 10, bgra: (0..200).flat_map(|i| [(i % 20 * 10) as u8; 4]).collect() };
        let v = part(&p, (40.0, 20.0), rect(10.0, 5.0, 20.0, 4.0), (20, 4));
        assert_eq!(v.len(), 320);
        assert!(v[0].abs_diff(48) <= 2 && v[19 * 4].abs_diff(143) <= 2, "{} {}", v[0], v[19 * 4]);
    }
}
