//! A frame of glass around the window in use, whoever it belongs to. It is a window of our own that lies around the other one and
//! lets every click through; the other program is never touched. It has a thread to itself and does nothing there until
//! something moves.
//!
//! What lies behind a window cannot be seen on the screen, because the window is in the way. So it is put together: the desktop,
//! and on it the windows below, taken one by one as the system draws them, like for the edges of our own panels (`live`). They
//! send a picture only when they change, and only where that is near the glass is anything drawn. A film is seen to go on in it, and
//! in front of windows that stand still nothing happens at all.
//!
//! Nobody sends pictures of the desktop. It is the wallpaper, with whatever a rare look at the screen has shown of its icons.
use crate::jobs::{Link, Msg};
use crate::live::{self, Order, Refused, Seen, Shot, Small, Top, Zone};
use crate::overlay::SHIFT;
use crate::pace::{self, Fine, Pace};
use smooth_compose::lens::{bands, Lens, Pane, Scene};
use smooth_core::color::Palette;
use smooth_core::optics::Cut;
use smooth_core::{rect, Rect};
use smooth_platform::image::{self, Pixels};
use smooth_platform::util::{self, hwnd, id};
use smooth_platform::{wallpaper, wins};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The corners of a window in Windows 11.
const CORNER: f32 = 8.0;
/// How far the glass goes on over the border of the window, in pixels. It ends in that and not beside it.
const JOIN: f32 = 2.0;
/// Pictures only change their size in steps like this, or everything would be made anew with each step of a window that grows.
const ROOM: f32 = 128.0;
/// Where the graphics card is so busy that pictures come less often than this, the frame stays away until the window is let go.
const SLOW: Duration = Duration::from_millis(100);
/// And how long that has to go on.
const ENOUGH: Duration = Duration::from_millis(400);
/// Glass that turned light or dark stays so for a while.
const STAY: Duration = Duration::from_secs(2);
/// After the last step of a window that moves by itself.
const SETTLED: Duration = Duration::from_millis(90);
/// The desktop is not looked at more often than this, and goes over into another wallpaper in that time.
const GLANCE: Duration = Duration::from_secs(5);
const FADES: Duration = Duration::from_secs(2);
/// Points along each side of the small picture that tells how bright it is behind the glass.
const DOTS: u32 = 64;
/// Longer than this nobody drags a window about. Should Windows forget to say that it was let go, that is not for ever.
const LONG: Duration = Duration::from_secs(60);

/// What the settings say.
#[derive(Clone, Copy, PartialEq)]
pub struct Style {
    /// For light glass and for dark.
    pub pals: [Palette; 2],
    pub dark: bool,
    pub adapt: bool,
    /// How the frame is cut. How wide the edge is in it is how thick the frame is. It has no middle to go over into.
    pub cut: Cut,
}

/// What the thread is told besides what the settings say (`WM_APP`): that windows have moved, that one has a new picture, and that
/// something has arrived which was fetched.
const WINDOWS: u32 = WM_APP + 1;
const PICTURE: u32 = WM_APP + 2;
const ARRIVED: u32 = WM_APP + 3;

/// The frame is there for as long as this is.
pub struct Frame {
    thread: u32,
    style: Arc<Mutex<Style>>,
    over: Arc<AtomicBool>,
}
impl Frame {
    pub fn start(style: Style, link: &Link) -> Option<Frame> {
        let style = Arc::new(Mutex::new(style));
        let (tell, told) = channel();
        let s = style.clone();
        let over = Arc::new(AtomicBool::new(false));
        let (end, link) = (over.clone(), link.clone());
        util::thread("frame", move || unsafe {
            // This gives the thread its message queue, so that nothing sent to it is lost.
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
            let _ = tell.send(GetCurrentThreadId());
            if let Err(e) = Work::run(s, &link) {
                eprintln!("no frame around windows: {e}");
                say(&format!("no frame: {e}"));
            }
            end.store(true, Relaxed);
        });
        told.recv().ok().map(|thread| Frame { thread, style, over })
    }
    pub fn style(&self, style: Style) {
        let mut now = self.style.lock().unwrap_or_else(|e| e.into_inner());
        if *now != style {
            *now = style;
            self.post(WM_APP);
        }
    }
    /// Windows have moved, come or gone.
    pub fn windows(&self) {
        self.post(WINDOWS);
    }
    fn post(&self, m: u32) {
        // The number of a thread that has ended may belong to another one by now.
        if self.over.load(Relaxed) {
            return;
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread, m, WPARAM(0), LPARAM(0));
        }
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        self.post(WM_QUIT);
    }
}

/// How it goes, beside the settings. Nothing about the windows is written.
fn say(s: &str) {
    pace::note("frame.log", s);
}

/// What happened since the last look.
#[derive(Clone, Copy, Default)]
struct News {
    front: bool,
    /// The window went out of sight. Its frame must not stay behind until all else is known.
    gone: bool,
    moved: bool,
    /// When it moved first, by the clock of the system.
    since: u32,
    /// Which window was taken hold of or let go. It may be one that is only just coming to the front.
    grabbed: isize,
    dropped: isize,
    desktop: bool,
    style: bool,
    windows: bool,
    picture: bool,
}
thread_local! {
    static NEWS: Cell<News> = Cell::new(News::default());
    static AROUND_WHOM: Cell<isize> = const { Cell::new(0) };
}
fn note(f: impl FnOnce(&mut News)) {
    let mut n = NEWS.get();
    f(&mut n);
    NEWS.set(n);
}

unsafe extern "system" fn hook(_: HWINEVENTHOOK, e: u32, h: HWND, object: i32, child: i32, _: u32, time: u32) {
    if object != OBJID_WINDOW.0 || child != 0 {
        return;
    }
    let ours = id(h) == AROUND_WHOM.get();
    note(|n| match e {
        EVENT_SYSTEM_FOREGROUND => n.front = true,
        // If both come at once, the last one counts.
        EVENT_SYSTEM_MOVESIZESTART => (n.grabbed, n.dropped) = (id(h), 0),
        EVENT_SYSTEM_MOVESIZEEND => n.dropped = id(h),
        EVENT_SYSTEM_MINIMIZEEND => n.front = true,
        EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_REORDER if ours => {
            if !n.moved {
                n.since = time;
            }
            n.moved = true;
        }
        EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_SYSTEM_MINIMIZESTART if ours => (n.front, n.gone) = (true, true),
        EVENT_OBJECT_UNCLOAKED if ours => n.front = true,
        _ => {}
    });
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => note(|n| n.desktop = true),
        WM_CLOSE => return LRESULT(0),
        _ => {}
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Where the glass is shown from.
enum Show {
    /// Straight from the graphics card.
    Card { chain: IDXGISwapChain1, dev: IDCompositionDesktopDevice, _target: IDCompositionTarget, sides: Vec<IDCompositionVisual2> },
    /// Where that cannot be: by way of memory.
    Memory(ID3D11Texture2D),
}
struct Stage {
    window: HWND,
    lens: Lens,
    pace: Pace,
    /// The graphics card it was made for.
    card: Option<(u32, i32)>,
    show: Show,
    to: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    /// How large the part is that is shown of it, and what of that lies over the window.
    clip: Option<((f32, f32), Rect)>,
}
impl Drop for Stage {
    fn drop(&mut self) {
        self.to = None;
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

fn window(card: bool) -> Result<HWND> {
    unsafe {
        let hi = GetModuleHandleW(None)?;
        let name = w!("SmoothGlassFrame");
        // The second time it is there already.
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hi.into(), lpszClassName: name, ..Default::default() });
        let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | if card { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) };
        let h = CreateWindowExW(style, name, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(hi.into()), None)?;
        if card {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        }
        let on = BOOL(1);
        let _ = DwmSetWindowAttribute(h, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as _, 4);
        Ok(h)
    }
}

impl Stage {
    /// On the graphics card that `monitor` is connected to, so that no picture has to go from one card to another.
    fn new(monitor: isize) -> Result<Stage> {
        let device = pace::device_for(monitor)?;
        // Pictures of windows arrive on threads of the system.
        let _ = unsafe { device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
        let mut pace = Pace::new(&device, live::REST)?;
        pace.rhythm.least = live::EVERY;
        // One on the screen, one that waits for it, and one to draw into.
        let _ = device.cast::<IDXGIDevice1>().and_then(|d| unsafe { d.SetMaximumFrameLatency(2) });
        let lens = Lens::new(device)?;
        let size = (64, 64);
        let on_card = |window: HWND| -> Result<Show> {
            unsafe {
                let dxgi: IDXGIDevice = lens.device.cast()?;
                let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let d = DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0,
                    Height: size.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 3,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                };
                let chain = factory.CreateSwapChainForComposition(&lens.device, &d, None)?;
                let dev: IDCompositionDesktopDevice = DCompositionCreateDevice2(&dxgi)?;
                let target = dev.CreateTargetForHwnd(window, true)?;
                let root = dev.CreateVisual()?;
                target.SetRoot(&root)?;
                // One for each side, so that Windows need not mix the empty middle with the window below it, over and over.
                let sides = (0..4)
                    .map(|_| {
                        let v = dev.CreateVisual()?;
                        v.SetContent(&chain)?;
                        root.AddVisual(&v, true, None)?;
                        Ok(v)
                    })
                    .collect::<Result<Vec<_>>>()?;
                dev.Commit()?;
                Ok(Show::Card { chain, dev, _target: target, sides })
            }
        };
        let w = window(true)?;
        let (window, show) = match on_card(w) {
            Ok(s) => {
                say("shown by the graphics card");
                (w, s)
            }
            Err(e) => {
                say(&format!("shown by way of memory: {e}"));
                unsafe {
                    let _ = DestroyWindow(w);
                }
                (window(false)?, Show::Memory(lens.canvas(size.0, size.1)?))
            }
        };
        Ok(Stage { window, lens, pace, card: card_of(monitor), show, to: None, size, clip: None })
    }

    /// Put a picture on the screen at `outer`, except for `hole`. `paint` draws it, after everything else the card has been given
    /// since `Pace::begin`. Returns whether it could be handed over; if not, it has to be drawn again in a moment.
    fn draw(&mut self, outer: Rect, (hole, radius): (Rect, f32), held: bool, paint: impl FnOnce(&Lens, &ID3D11RenderTargetView)) -> Result<bool> {
        let seen = (outer.w as u32, outer.h as u32);
        let size = if matches!(self.show, Show::Card { .. }) { room(self.size, seen, held) } else { seen };
        if self.size != size {
            self.to = None;
            // The old picture can only change its size once nobody holds on to it, the card included.
            unsafe {
                self.lens.context.ClearState();
                self.lens.context.Flush();
            }
            match &mut self.show {
                Show::Card { chain, .. } => unsafe { chain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))? },
                Show::Memory(t) => *t = self.lens.canvas(size.0, size.1)?,
            }
            self.size = size;
        }
        if self.to.is_none() {
            self.to = Some(match &self.show {
                Show::Card { chain, .. } => self.lens.target(&unsafe { chain.GetBuffer::<ID3D11Texture2D>(0)? })?,
                Show::Memory(t) => self.lens.target(t)?,
            });
        }
        let Some(to) = &self.to else { return Ok(false) };
        self.lens.clear(to);
        paint(&self.lens, to);
        match &self.show {
            Show::Card { chain, dev, sides, .. } => {
                self.pace.mark("frame, optics");
                self.pace.end();
                let t = Instant::now();
                // Not waiting for the screen: the window moves now, and its picture with it.
                match unsafe { chain.Present(0, DXGI_PRESENT_DO_NOT_WAIT) } {
                    DXGI_ERROR_WAS_STILL_DRAWING => return Ok(false),
                    done => done.ok()?,
                }
                self.pace.handed(t.elapsed());
                let clip = Some(((outer.w, outer.h), hole.offset(-outer.x, -outer.y)));
                if self.clip != clip {
                    self.clip = clip;
                    let hole = Some((hole.offset(-outer.x, -outer.y), radius));
                    for (v, b) in sides.iter().zip(bands(rect(0.0, 0.0, outer.w, outer.h), hole)) {
                        unsafe { v.SetClip2(&D2D_RECT_F { left: b.x, top: b.y, right: b.right(), bottom: b.bottom() })? };
                    }
                    unsafe { dev.Commit()? };
                }
                self.place(outer)?;
            }
            Show::Memory(t) => {
                let px = self.lens.read(t);
                self.pace.end();
                let px = px?;
                self.place(outer)?;
                unsafe { layered(self.window, size, &px)? };
            }
        }
        Ok(true)
    }
    fn place(&self, r: Rect) -> Result<()> {
        let how = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOREDRAW;
        unsafe { SetWindowPos(self.window, None, r.x as i32, r.y as i32, r.w as i32, r.h as i32, how) }
    }
    fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.window, SW_HIDE);
        }
    }
    fn shown(&self) -> bool {
        unsafe { IsWindowVisible(self.window).as_bool() }
    }
    /// Right above the window it surrounds, and below everything that lies on that, such as its menus.
    fn above(&self, h: HWND) {
        unsafe {
            let after = match GetWindow(h, GW_HWNDPREV) {
                Ok(p) if p == self.window && self.shown() => return,
                Ok(p) if p == self.window => None,
                // It must not end up among the windows that are always on top because of one of them.
                Ok(p) if !p.is_invalid() && top(p) == top(h) => Some(p),
                _ => Some(if top(h) { HWND_TOPMOST } else { HWND_TOP }),
            };
            let still = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
            if top(self.window) && !top(h) {
                // The last window was always on top. `HWND_TOP` alone would leave the frame up there.
                let _ = SetWindowPos(self.window, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
            let _ = SetWindowPos(self.window, after, 0, 0, 0, 0, if after.is_none() { still | SWP_NOZORDER } else { still });
        }
    }
}
/// How large a picture has to be for something as large as `seen`, if it is `now`. While it changes its size by hand it only grows.
fn room(now: (u32, u32), seen: (u32, u32), held: bool) -> (u32, u32) {
    let up = |v: u32| v.div_ceil(ROOM as u32) * ROOM as u32;
    let want = (up(seen.0), up(seen.1));
    if held {
        (want.0.max(now.0), want.1.max(now.1))
    } else {
        want
    }
}
/// Show a premultiplied picture in a window without the graphics card.
unsafe fn layered(h: HWND, (w, height): (u32, u32), px: &[u8]) -> Result<()> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(height as i32), biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let done = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).and_then(|b| {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len().min(w as usize * height as usize * 4));
            let old = SelectObject(dc, b.into());
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let r = UpdateLayeredWindow(h, None, None, Some(&SIZE { cx: w as i32, cy: height as i32 }), Some(dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(dc, old);
            let _ = DeleteObject(b.into());
            r
        });
        let _ = DeleteDC(dc);
        done
    }
}

/// A window that can have a frame, though perhaps not as it is now. It does not change, and is not cheap to find out.
fn follows(h: isize) -> bool {
    unsafe {
        let mut b = [0u16; 64];
        let n = GetClassNameW(hwnd(h), &mut b).max(0) as usize;
        h != 0
            && IsWindow(Some(hwnd(h))).as_bool()
            && !matches!(String::from_utf16_lossy(&b[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow")
            && !wins::shell_overlay(h)
    }
}
/// Where to put the frame around it now. `None` where it gets none: while it fills the screen, is out of sight or very small.
fn wants(h: isize) -> Option<Rect> {
    unsafe {
        let w = hwnd(h);
        if h == 0 || !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || IsZoomed(w).as_bool() {
            return None;
        }
        let mut hidden = 0u32;
        let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut hidden as *mut _ as _, 4);
        let style = WINDOW_STYLE(GetWindowLongW(w, GWL_STYLE) as u32);
        (hidden == 0 && (style.contains(WS_CAPTION) || style.contains(WS_THICKFRAME)) && wins::fullscreen(h).is_none()).then(|| outline(h))?
    }
}
/// Its outline as it is seen.
fn outline(h: isize) -> Option<Rect> {
    let r = wins::seen(h, unsafe { MonitorFromWindow(hwnd(h), MONITOR_DEFAULTTONEAREST) }.0 as isize)?;
    (r.w >= 120.0 && r.h >= 60.0).then_some(r)
}
/// Whether it is always on top.
fn top(h: HWND) -> bool {
    WINDOW_EX_STYLE(unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST)
}
/// The uppermost window that gets a frame, or 0.
fn topmost() -> isize {
    unsafe {
        let mut w = GetTopWindow(None).unwrap_or_default();
        for _ in 0..500 {
            if w.is_invalid() {
                break;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            // Whatever is always on top is seldom what somebody works with.
            if pid != GetCurrentProcessId() && !top(w) && IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && follows(id(w)) && wants(id(w)).is_some() {
                return id(w);
            }
            w = GetWindow(w, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    0
}
/// The graphics card a monitor is connected to.
fn card_of(monitor: isize) -> Option<(u32, i32)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for i in 0.. {
            let card = factory.EnumAdapters1(i).ok()?;
            let its = |n| card.EnumOutputs(n).ok().and_then(|o| o.GetDesc().ok());
            if (0..).map_while(its).any(|o| o.Monitor.0 as isize == monitor) {
                let l = card.GetDesc1().ok()?.AdapterLuid;
                return Some((l.LowPart, l.HighPart));
            }
        }
        None
    }
}

/// Where nothing lies on the desktop but what belongs there, it is as `p` shows it. All the rest of that picture is made clear.
/// `origin`: its corner. `on`: what lies there.
fn bare(p: &mut Pixels, origin: (i32, i32), on: &[Rect]) {
    let (w, h) = (p.w as usize, p.h as usize);
    for px in p.bgra.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    for r in on {
        let r = r.offset(-origin.0 as f32, -origin.1 as f32);
        let (l, right) = (r.x.floor().clamp(0.0, w as f32) as usize, r.right().ceil().clamp(0.0, w as f32) as usize);
        for y in r.y.floor().clamp(0.0, h as f32) as usize..r.bottom().ceil().clamp(0.0, h as f32) as usize {
            if l < right {
                p.bgra[(y * w + l) * 4..(y * w + right) * 4].fill(0);
            }
        }
    }
}
/// Where glass of ours takes clicks, and so where it is seen. The windows themselves are as large as the screen.
fn ours() -> Vec<Rect> {
    unsafe extern "system" fn each(h: HWND, p: LPARAM) -> BOOL {
        unsafe {
            let found = &mut *(p.0 as *mut Vec<Rect>);
            let mut own = 0;
            GetWindowThreadProcessId(h, Some(&mut own));
            let style = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            let mut at = RECT::default();
            if own != GetCurrentProcessId() || !IsWindowVisible(h).as_bool() || style.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT) || GetWindowRect(h, &mut at).is_err() {
                return true.into();
            }
            let region = CreateRectRgn(0, 0, 0, 0);
            if GetWindowRgn(h, region) == RGN_ERROR {
                found.push(rect(at.left as f32, at.top as f32, (at.right - at.left) as f32, (at.bottom - at.top) as f32));
            } else {
                let head = size_of::<RGNDATAHEADER>();
                // As numbers of four bytes, which is how they have to lie in memory.
                let mut data = vec![0i32; (GetRegionData(region, 0, None) as usize).div_ceil(4)];
                if data.len() * 4 >= head && GetRegionData(region, data.len() as u32 * 4, Some(data.as_mut_ptr() as _)) > 0 {
                    let boxes = data[head / 4..].as_chunks::<4>().0.iter().take(data[2].max(0) as usize);
                    found.extend(boxes.map(|b| rect((at.left + b[0]) as f32, (at.top + b[1]) as f32, (b[2] - b[0]) as f32, (b[3] - b[1]) as f32)));
                }
            }
            let _ = DeleteObject(region.into());
            true.into()
        }
    }
    let mut found: Vec<Rect> = vec![];
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found
}
/// What can be seen of the desktop on a monitor, with its icons, and clear where anything lies on it. `None` if something has moved
/// meanwhile. `frame`: ours. Takes a while.
fn desktop(m: &util::Monitor, frame: isize) -> Option<Pixels> {
    unsafe {
        // Older versions of Windows cannot leave ours out. Then its place must not change either.
        let ring = || {
            let mut at = RECT::default();
            let _ = GetWindowRect(hwnd(frame), &mut at);
            (IsWindowVisible(hwnd(frame)).as_bool(), at)
        };
        let excluded = SetWindowDisplayAffinity(hwnd(frame), WDA_EXCLUDEFROMCAPTURE).is_ok();
        let there = (live::windows(), ring());
        if excluded {
            // The next picture may already be on its way.
            let _ = DwmFlush();
            let _ = DwmFlush();
        }
        let p = image::screen(m.x, m.y, m.w, m.h);
        if excluded {
            let _ = SetWindowDisplayAffinity(hwnd(frame), WDA_NONE);
        }
        let mut p = p?;
        let now = (live::windows(), ring());
        if now.0 != there.0 || !excluded && now.1 != there.1 {
            return None;
        }
        // With their shadows, for these come and go.
        let far = -24.0 * m.scale;
        let mut on: Vec<Rect> = ours().iter().map(|r| r.inset(far, far)).collect();
        on.extend(there.0.iter().map(|t| t.at));
        if !excluded {
            let at = there.1 .1;
            on.push(rect(at.left as f32, at.top as f32, (at.right - at.left) as f32, (at.bottom - at.top) as f32));
        }
        bare(&mut p, (m.x, m.y), &on);
        Some(p)
    }
}

/// Everything that can be seen in the frame around a window at `r` lies in here, and how the frame is cut. `m`: the screen.
fn zone(r: Rect, cut: &Cut, m: &util::Monitor) -> (Zone, Cut) {
    let wide = thick(cut, m.scale) + JOIN;
    // It is glass up to the window, and is gone where that begins.
    let cut = Cut { wide: wide / m.scale, joins: JOIN / wide, ..*cut };
    let glass = r.inset(JOIN - wide, JOIN - wide).offset(-m.x as f32, -m.y as f32);
    (Zone::of(glass, wide, &cut, m.scale, (m.x, m.y), (m.w as f32, m.h as f32)), cut)
}
/// How thick the frame is, in pixels.
fn thick(cut: &Cut, k: f32) -> f32 {
    (cut.wide * k).round().max(1.0)
}
/// The same zone with room to spare, so that its picture can stay as large as it is for a while.
fn roomy(z: &Zone, m: &util::Monitor) -> Zone {
    let (w, h) = (((z.at.w / ROOM).ceil() * ROOM).min(m.w as f32), ((z.at.h / ROOM).ceil() * ROOM).min(m.h as f32));
    let x = z.at.x.min((m.x + m.w) as f32 - w).max(m.x as f32);
    let y = z.at.y.min((m.y + m.h) as f32 - h).max(m.y as f32);
    Zone { at: rect(x, y, w, h), hole: z.hole }
}
/// How bright it is behind a frame `far` pixels thick around `r`, 0–1. `px`: a small picture of what is in `at`. `None` where nothing
/// is known of that.
fn brightness(px: &[u8], at: Rect, r: Rect, far: f32) -> Option<f32> {
    let out = r.inset(-far, -far);
    let inside = |r: &Rect, x: f32, y: f32| x >= r.x && y >= r.y && x < r.right() && y < r.bottom();
    let (mut sum, mut n) = (0.0, 0.0f32);
    for (i, c) in px.as_chunks::<4>().0.iter().enumerate() {
        let of = |i: u32, from: f32, size: f32| from + (i as f32 + 0.5) * size / DOTS as f32;
        let (x, y) = (of(i as u32 % DOTS, at.x, at.w), of(i as u32 / DOTS, at.y, at.h));
        if c[3] > 250 && inside(&out, x, y) && !inside(&r, x, y) {
            let v = |i: usize| c[i] as f32 / 255.0;
            sum += smooth_core::color::Color { r: v(2), g: v(1), b: v(0), a: 1.0 }.luminance();
            n += 1.0;
        }
    }
    (n >= 8.0).then_some(sum / n)
}

/// How one move by hand went, for the notes.
#[derive(Default)]
struct Tally {
    moves: u32,
    drawn: u32,
    /// The longest it took the frame to follow, and the longest time between two pictures, in ms.
    late: u32,
    step: u128,
}
/// How well the pictures follow one another while something moves behind the frame: a line in the notes now and then.
struct Film {
    since: Option<Instant>,
    last: Instant,
    pictures: u32,
    gap: Duration,
}
impl Film {
    fn new() -> Film {
        Film { since: None, last: Instant::now(), pictures: 0, gap: Duration::ZERO }
    }
    fn picture(&mut self, now: Instant, work: f32) {
        let gap = now - self.last;
        self.last = now;
        let Some(since) = self.since.filter(|_| gap < Duration::from_millis(1500)) else {
            (self.since, self.pictures, self.gap) = (Some(now), 0, Duration::ZERO);
            return;
        };
        self.pictures += 1;
        self.gap = self.gap.max(gap);
        let t = (now - since).as_secs_f32();
        if t > 10.0 {
            say(&format!("{:.0} pictures a second, {:.2} ms of the card each, longest pause {} ms", self.pictures as f32 / t, work * 1000.0, self.gap.as_millis()));
            self.since = None;
        }
    }
}

/// What was fetched on another thread.
enum Fetched {
    /// The wallpaper of a monitor, half as large.
    Wall(isize, Pixels),
    /// The desktop as it was seen on the screen, clear where anything lay on it, if there is anything new.
    Desktop(isize, Option<Pixels>),
}
/// The desktop of one monitor, as large as that.
struct Ground {
    monitor: isize,
    from: ID3D11ShaderResourceView,
    to: ID3D11RenderTargetView,
}
/// What is behind the frame, put together, and how large that is.
struct Behind {
    all: ID3D11Texture2D,
    from: ID3D11ShaderResourceView,
    to: ID3D11RenderTargetView,
    size: (u32, u32),
}
impl Behind {
    /// To find out how bright that is.
    fn shrink(&self, lens: &Lens, small: &Small) {
        lens.clear(&small.to);
        let dots = (small.size.0 as f32, small.size.1 as f32);
        lens.lay(&self.from, &small.to, (0, 0), rect(0.0, 0.0, dots.0, dots.1), [self.size.0 as f32 / dots.0, self.size.1 as f32 / dots.1]);
        small.ask(lens);
    }
}
/// All that lives on one graphics card.
struct Card {
    stage: Stage,
    /// The device as those who take pictures want it. `None` where windows cannot be taken at all.
    taker: Option<IDirect3DDevice>,
    shots: Vec<Shot>,
    ground: Option<Ground>,
    behind: Option<Behind>,
    blurred: Option<Scene>,
    small: Option<Small>,
}
impl Card {
    fn new(monitor: isize) -> Result<Card> {
        let stage = Stage::new(monitor)?;
        let taker = if GraphicsCaptureSession::IsSupported().unwrap_or(false) { live::taker(&stage.lens.device).ok() } else { None };
        if taker.is_none() {
            say("no windows can be taken: only light in front of them");
        }
        Ok(Card { stage, taker, shots: vec![], ground: None, behind: None, blurred: None, small: None })
    }
    /// The desktop of this monitor from its wallpaper alone.
    fn found(&mut self, m: &util::Monitor, wall: &Pixels) -> Result<()> {
        let lens = &self.stage.lens;
        let size = (m.w as f32, m.h as f32);
        let all = lens.canvas(m.w as u32, m.h as u32)?;
        let g = Ground { monitor: m.id, from: lens.view(&all)?, to: lens.target(&all)? };
        lens.desk(&lens.view(&lens.upload(wall.w, wall.h, &wall.bgra)?)?, size, &g.to, (0.0, 0.0), rect(0.0, 0.0, size.0, size.1));
        self.ground = Some(g);
        Ok(())
    }
    /// Put everything together that is behind the frame, and blur it. `z` is where, `windows` are the ones there.
    fn prepare(&mut self, z: &Zone, windows: &[Seen], m: &util::Monitor, cut: &Cut) -> Result<()> {
        let lens = &self.stage.lens;
        let size = (z.at.w as u32, z.at.h as u32);
        if self.behind.as_ref().is_none_or(|b| b.size != size) {
            let all = lens.canvas(size.0, size.1)?;
            self.behind = Some(Behind { from: lens.view(&all)?, to: lens.target(&all)?, all, size });
        }
        let (Some(b), Some(g)) = (&self.behind, &self.ground) else { return Ok(()) };
        live::put_together(lens, &g.from, (m.w as f32, m.h as f32), (m.x, m.y), z, windows, &mut self.shots, &b.to)?;
        self.stage.pace.mark("frame, putting together");
        lens.prepare_ring(&mut self.blurred, &b.all, z.at, m.scale, cut)?;
        self.stage.pace.mark("frame, blur");
        if let Some(b) = &mut self.blurred {
            b.open = windows.iter().any(|w| !w.taken);
        }
        Ok(())
    }
}

struct Work {
    /// The thread itself, to be told of what happens on others.
    thread: u32,
    style: Arc<Mutex<Style>>,
    card: Option<Card>,
    /// The window it is around, where that was when last drawn, and the screen it is on.
    target: isize,
    drawn: Option<Rect>,
    monitor: Option<util::Monitor>,
    dark: Option<bool>,
    /// When it turned light or dark the last time.
    turned: Option<Instant>,
    /// When to look how bright it is behind the glass, and whether the answer is still to come.
    bright: Option<Instant>,
    asked_bright: bool,
    /// Being moved or resized by hand, and since when.
    held: Option<Instant>,
    /// When to see to what has to wait until the window has come to rest.
    look: Option<Instant>,
    heard: Option<HWINEVENTHOOK>,
    /// All windows from the top, and whether they have to be listed anew.
    all: Vec<Top>,
    list: bool,
    /// Until when others are followed by their places, because one was heard to move, and since when that goes on.
    follow: Option<Instant>,
    followed: Option<Instant>,
    /// The ones behind the frame, and whether these may be others by now.
    windows: Vec<Seen>,
    aim: bool,
    refused: Refused,
    /// There may be new pictures of them; what the frame shows is no longer right; and since when that is in doubt.
    pending: bool,
    fresh: bool,
    doubt: Option<Instant>,
    /// Not before then, because it was too early for the card.
    early: Option<Instant>,
    walls: Vec<(isize, Pixels)>,
    fetched: (Sender<Fetched>, Receiver<Fetched>),
    /// When the desktop was looked at last, and whether that is still going on.
    glanced: Option<Instant>,
    glancing: bool,
    /// Pictures come one after the other, so waiting has to end when it should.
    fine: Option<(Fine, Instant)>,
    tally: Tally,
    film: Film,
    /// Not to be seen until the window is let go.
    away: bool,
    /// Since when the card has been too slow, and how many pictures there were by then.
    busy: Option<(Instant, u32)>,
    /// The monitor whose graphics card was last asked for.
    asked: isize,
    /// Do not try again and again where it does not work.
    failed: u32,
}

impl Work {
    fn run(style: Arc<Mutex<Style>>, link: &Link) -> Result<()> {
        let mut w = Work {
            thread: unsafe { GetCurrentThreadId() },
            style,
            card: None,
            target: 0,
            drawn: None,
            monitor: None,
            dark: None,
            turned: None,
            bright: None,
            asked_bright: false,
            held: None,
            look: None,
            heard: None,
            all: vec![],
            list: false,
            follow: None,
            followed: None,
            windows: vec![],
            aim: false,
            refused: Refused::default(),
            pending: false,
            fresh: false,
            doubt: None,
            early: None,
            walls: vec![],
            fetched: channel(),
            glanced: None,
            glancing: false,
            fine: None,
            tally: Tally::default(),
            film: Film::new(),
            away: false,
            busy: None,
            asked: 0,
            failed: 0,
        };
        // Nobody is asked anything: this only says that pictures of single windows are wanted without a line around them.
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|a| a.join());
        unsafe {
            // It sleeps nearly always. When it does not, it has to keep up with somebody's hand.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
        w.asked = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY).0 as isize };
        w.card = Some(Card::new(w.asked)?);
        w.fetch_walls();
        let outside = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let hooks = [(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND), (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND)]
            .map(|(a, b)| unsafe { SetWinEventHook(a, b, None, Some(hook), 0, 0, outside) });
        note(|n| n.front = true);
        w.listen(link);
        for h in hooks.into_iter().chain(w.heard.take()) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        Ok(())
    }
    fn listen(&mut self, link: &Link) {
        let mut m = MSG::default();
        loop {
            unsafe {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    match m.message {
                        WM_QUIT => return,
                        WM_APP if m.hwnd.is_invalid() => note(|n| n.style = true),
                        WINDOWS if m.hwnd.is_invalid() => note(|n| n.windows = true),
                        PICTURE if m.hwnd.is_invalid() => note(|n| n.picture = true),
                        // Its only purpose is to end the waiting.
                        ARRIVED if m.hwnd.is_invalid() => {}
                        _ => {
                            DispatchMessageW(&m);
                        }
                    }
                }
            }
            if let Err(e) = self.act(NEWS.take()) {
                eprintln!("frame: {e}");
                say(&format!("error: {e}"));
                self.failed += 1;
                let lost = self.card.as_ref().is_some_and(|c| pace::lost(&c.stage.lens.device));
                self.forget();
                self.card = None;
                if lost {
                    // If the frame was the cause, to start again would only do it again.
                    say("the graphics card was reset");
                    link.send(Msg::CardLost);
                    return;
                }
                if self.failed > 5 {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                self.card = Card::new(self.asked).ok();
                self.look = Some(Instant::now());
                if self.card.is_none() {
                    return;
                }
            }
            let wait = self.wait(Instant::now()).map_or(INFINITE, |t| t.as_micros().div_ceil(1000) as u32);
            unsafe { MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        }
    }
    /// How long there is nothing to do, if nobody says anything.
    fn wait(&self, now: Instant) -> Option<Duration> {
        let seen = self.target != 0 && !self.away;
        // The first pictures of windows are waited for, but not for ever.
        let first = self.card.iter().flat_map(|c| &c.shots).filter(|s| s.last.is_none()).map(|s| s.since + live::FIRST);
        let mut all: Vec<Option<Instant>> = vec![self.look, self.early, self.fine.as_ref().map(|f| f.1 + live::LIVELY)];
        if seen {
            all.push(self.follow.map(|_| now + live::STEP));
            all.push(self.doubt.filter(|_| self.early.is_none()).map(|t| t + live::SURE));
            all.push(if self.asked_bright { Some(now + live::STEP) } else { self.bright });
            all.push(self.refused.next(now).map(|t| now + t));
            all.push((self.list || self.aim).then_some(now));
        }
        all.into_iter().flatten().chain(first).min().map(|t| t.saturating_duration_since(now))
    }

    fn act(&mut self, n: News) -> Result<()> {
        let now = Instant::now();
        self.early.take_if(|t| *t <= now);
        if n.desktop {
            self.monitor = None;
            // A monitor may be connected to another card now, and the desktop takes a while to go over into the next picture.
            (self.asked, self.glanced) = (0, None);
            self.fetch_walls();
            self.soon(FADES);
        }
        if n.style {
            (self.fresh, self.aim) = (true, true);
            // Whether light or dark suits it better may be up to somebody else now.
            self.bright = Some(now);
        }
        self.arrived()?;
        if n.gone {
            self.vanish();
        }
        let before = self.target;
        if n.front {
            self.front();
        }
        self.fine.take_if(|f| f.1 + live::LIVELY <= now);
        if self.target == 0 {
            return Ok(());
        }
        if n.grabbed == self.target {
            (self.held, self.away, self.busy, self.tally) = (Some(now), false, None, Tally::default());
            self.list = true;
        }
        if n.dropped == self.target {
            if self.held.is_some() {
                self.told();
            }
            (self.held, self.away, self.busy) = (None, false, None);
            self.aim = true;
            self.soon(Duration::ZERO);
        }
        if n.windows || n.front {
            self.list = true;
            self.follow = Some(now + live::FOLLOW);
        }
        self.pending |= n.picture;
        if n.moved && self.target == before {
            self.moved()?;
            if self.held.is_some() {
                self.tally.moves += 1;
                self.tally.late = self.tally.late.max(unsafe { GetTickCount() }.wrapping_sub(n.since));
            }
        }
        if self.look.is_some_and(|t| t <= now) {
            self.look = None;
            if self.held.is_none() {
                self.look()?;
            }
        }
        if self.away {
            return Ok(());
        }
        self.others(now);
        if std::mem::take(&mut self.aim) {
            self.aim()?;
        }
        self.draw()?;
        self.shade(false)
    }
    /// Pictures of the wallpaper, which take a while to make.
    fn fetch_walls(&self) {
        let (to, thread) = (self.fetched.0.clone(), self.thread);
        util::thread("frame wallpaper", move || {
            for m in util::monitors() {
                // Half the size is sharp enough for what is bent.
                let p = wallpaper::pixels(&wallpaper::current(m.x + m.w / 2, m.y + m.h / 2), (m.w / 2).max(1) as u32, (m.h / 2).max(1) as u32);
                tell(thread, &to, Fetched::Wall(m.id, p));
            }
        });
    }
    /// See what the desktop looks like where it can be seen, unless nothing of it is behind the frame.
    fn glance(&mut self, now: Instant) {
        let Some(m) = self.monitor() else { return };
        let Some(r) = self.drawn else { return };
        let z = zone(r, &self.cut(), &m).0.at;
        let covered = self.windows.iter().any(|w| w.at.x <= z.x && w.at.y <= z.y && w.at.right() >= z.right() && w.at.bottom() >= z.bottom());
        if covered || self.glancing || self.held.is_some() {
            return;
        }
        if let Some(t) = self.glanced.map(|t| t + GLANCE).filter(|t| *t > now) {
            self.look = Some(self.look.map_or(t, |l| l.min(t)));
            return;
        }
        (self.glanced, self.glancing) = (Some(now), true);
        let frame = self.card.as_ref().map_or(0, |c| id(c.stage.window));
        let (to, thread) = (self.fetched.0.clone(), self.thread);
        util::thread("frame desktop", move || tell(thread, &to, Fetched::Desktop(m.id, desktop(&m, frame))));
    }
    /// Take what was fetched.
    fn arrived(&mut self) -> Result<()> {
        while let Ok(f) = self.fetched.1.try_recv() {
            match f {
                Fetched::Wall(id, p) => {
                    self.walls.retain(|w| w.0 != id);
                    self.walls.push((id, p));
                    if let Some(c) = self.card.as_mut().filter(|c| c.ground.as_ref().is_some_and(|g| g.monitor == id)) {
                        c.ground = None;
                    }
                    self.fresh = true;
                }
                Fetched::Desktop(id, p) => {
                    self.glancing = false;
                    let Some(p) = p else { continue };
                    let Some(c) = &self.card else { continue };
                    if let Some(g) = c.ground.as_ref().filter(|g| g.monitor == id) {
                        let lens = &c.stage.lens;
                        lens.lay(&lens.view(&lens.upload(p.w, p.h, &p.bgra)?)?, &g.to, (0, 0), rect(0.0, 0.0, p.w as f32, p.h as f32), [1.0; 2]);
                        self.fresh = true;
                    }
                }
            }
        }
        Ok(())
    }
    /// Everything that was known about the window and what is behind it.
    fn forget(&mut self) {
        if let Some(c) = &mut self.card {
            c.shots.clear();
        }
        self.windows.clear();
        (self.drawn, self.doubt, self.early, self.bright, self.asked_bright, self.follow, self.followed) = (None, None, None, None, false, None, None);
        (self.fresh, self.pending, self.list, self.aim) = (true, false, true, true);
    }
    /// Out of sight, for now. Then nobody has to send pictures either, and their memory can be used by others.
    fn vanish(&mut self) {
        if let Some(c) = &mut self.card {
            c.stage.hide();
            (c.behind, c.blurred) = (None, None);
        }
        self.forget();
    }
    /// For the notes. Only numbers.
    fn told(&self) {
        let t = &self.tally;
        let away = if self.away { ", hidden at the end" } else { "" };
        let shots = self.card.as_ref().map_or(&[][..], |c| &c.shots);
        let came = shots.iter().filter(|s| s.last.is_some()).count();
        say(&format!("moved: {} steps, {} pictures up to {} ms apart, at most {} ms late; {} windows below taken, {came} came{away}", t.moves, t.drawn, t.step, t.late, shots.len()));
    }
    fn soon(&mut self, after: Duration) {
        self.look = Some(Instant::now() + after);
    }

    /// Another window is in front, or something became of the one that was.
    fn front(&mut self) {
        let h = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        // A panel of ours has the keyboard for a moment. The window behind it keeps its frame.
        // The same while nothing is in front, between one window and the next.
        let h = if h.is_invalid() || pid == unsafe { GetCurrentProcessId() } {
            // Switched on in our own settings there is none yet, and nobody would see that anything has happened.
            if self.target == 0 {
                topmost()
            } else {
                self.target
            }
        } else {
            id(h)
        };
        // One that fills the screen now or is not there yet may get its frame later.
        let h = if h == self.target && unsafe { IsWindow(Some(hwnd(h))).as_bool() } || follows(h) { h } else { 0 };
        if h == self.target && h != 0 {
            if let Some(c) = self.card.as_ref().filter(|c| c.stage.shown()) {
                c.stage.above(hwnd(h));
            }
            return self.soon(SETTLED);
        }
        self.leave();
        if h == 0 {
            return;
        }
        self.target = h;
        AROUND_WHOM.set(h);
        unsafe {
            let thread = GetWindowThreadProcessId(hwnd(h), None);
            // Places are reported for everything that moves, the pointer included, so listen to one thread only.
            let all = SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_UNCLOAKED, None, Some(hook), 0, thread, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
            self.heard = (!all.is_invalid()).then_some(all);
        }
        // Until it has finished opening.
        self.soon(Duration::from_millis(180));
    }
    fn leave(&mut self) {
        if let Some(f) = self.heard.take() {
            unsafe {
                let _ = UnhookWinEvent(f);
            }
        }
        AROUND_WHOM.set(0);
        self.vanish();
        (self.target, self.look, self.held, self.away, self.turned, self.dark) = (0, None, None, false, None, None);
    }

    /// It moved, by hand or by itself. The frame goes with it at once.
    fn moved(&mut self) -> Result<()> {
        if self.away {
            return Ok(());
        }
        let Some(r) = wants(self.target) else {
            // Maximised, for one. It may be on its way back.
            self.vanish();
            self.soon(SETTLED);
            return Ok(());
        };
        if self.held.is_some() && self.elsewhere() {
            // To change cards takes too long to do it under somebody's hand.
            self.vanish();
            self.away = true;
            return Ok(());
        }
        // A maximised window that is pulled away from the top has no frame yet.
        if self.drawn != Some(r) && (self.held.is_some() || self.drawn.is_some()) {
            // The window first, which costs nothing. What is seen in it may follow when the card has time.
            self.along(r)?;
            (self.fresh, self.aim) = (true, true);
        } else if let Some(c) = self.card.as_ref().filter(|c| c.stage.shown()) {
            c.stage.above(hwnd(self.target));
        }
        if self.held.is_none() {
            self.soon(SETTLED);
        }
        Ok(())
    }
    fn along(&mut self, r: Rect) -> Result<()> {
        if self.drawn.is_some_and(|d| (d.w, d.h) == (r.w, r.h)) {
            let wide = thick(&self.cut(), self.monitor().map_or(1.0, |m| m.scale));
            // On a screen with other sizes it has to be drawn first.
            let same = self.card.as_ref().is_some_and(|c| c.stage.clip.is_none_or(|(size, _)| size == (r.w + 2.0 * wide, r.h + 2.0 * wide)));
            if let Some(c) = self.card.as_ref().filter(|_| same) {
                c.stage.place(r.inset(-wide, -wide))?;
            }
        }
        Ok(())
    }
    fn screen_of(&self) -> isize {
        unsafe { MonitorFromWindow(hwnd(self.target), MONITOR_DEFAULTTONEAREST).0 as isize }
    }
    fn monitor(&mut self) -> Option<util::Monitor> {
        let id = self.screen_of();
        if self.monitor.as_ref().is_none_or(|m| m.id != id) {
            self.monitor = util::monitors().into_iter().find(|m| m.id == id);
        }
        self.monitor.clone()
    }
    fn style(&self) -> Style {
        *self.style.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn cut(&self) -> Cut {
        self.style().cut
    }
    /// Whether the monitor the window is on now is connected to another graphics card than the one in use.
    fn elsewhere(&mut self) -> bool {
        let now = self.screen_of();
        if now == self.asked {
            return false;
        }
        let card = card_of(now);
        let other = card.is_some() && self.card.as_ref().is_some_and(|c| c.stage.card != card);
        if !other {
            self.asked = now;
        }
        other
    }

    /// The window has come to rest, or may have a frame now.
    fn look(&mut self) -> Result<()> {
        if self.card.as_ref().is_some_and(|c| pace::lost(&c.stage.lens.device)) {
            // Nothing may have been drawn since, so nobody else has noticed.
            return Err(DXGI_ERROR_DEVICE_REMOVED.into());
        }
        let Some(r) = wants(self.target) else {
            self.vanish();
            return Ok(());
        };
        if self.elsewhere() {
            self.asked = self.screen_of();
            self.forget();
            self.card = None;
            self.card = Some(Card::new(self.asked)?);
        }
        if self.drawn != Some(r) {
            (self.fresh, self.aim) = (true, true);
        } else if let Some(c) = self.card.as_ref().filter(|c| !c.stage.shown()) {
            c.stage.above(hwnd(self.target));
        }
        self.glance(Instant::now());
        Ok(())
    }
    /// Keep up with the other windows.
    fn others(&mut self, now: Instant) {
        // One that never sends anything must not keep the others from being seen.
        let silent: Vec<isize> = self.card.iter().flat_map(|c| &c.shots).filter(|s| s.last.is_none() && now >= s.since + live::FIRST).map(|s| s.window).collect();
        for h in silent {
            say("a window sends no pictures");
            self.refused.add(h, now, live::SILENT);
            if let Some(c) = &mut self.card {
                c.shots.retain(|s| s.window != h);
            }
            self.aim = true;
        }
        self.aim |= self.refused.over(now);
        // While ours is held the others stay where they are.
        if self.follow.is_some() && self.held.is_none() && wins::HELD.load(Relaxed) && now < *self.followed.get_or_insert(now) + LONG {
            self.follow = Some(now + live::FOLLOW);
        }
        if std::mem::take(&mut self.list) {
            self.all = live::windows();
            self.aim = true;
        } else if self.follow.is_some() {
            for t in &mut self.all {
                self.aim |= t.look();
            }
        }
        if self.follow.take_if(|t| *t <= now).is_some() {
            self.followed = None;
            // What they have left may be desktop.
            self.glance(now);
        }
    }
    /// See to it that the windows below are taken that can be seen in the frame.
    fn aim(&mut self) -> Result<()> {
        let (Some(r), Some(m)) = (wants(self.target), self.monitor()) else { return Ok(()) };
        if self.drawn.is_none() && self.held.is_none() && self.look.is_some() {
            // It is not there yet.
            self.aim = false;
            return Ok(());
        }
        let near = roomy(&zone(r, &self.cut(), &m).0, &m);
        // From below ours on. The picture of the window itself is of no use.
        let from = self.all.iter().position(|t| t.window == self.target).map_or(self.all.len(), |i| i + 1);
        let Some(c) = &mut self.card else { return Ok(()) };
        let (below, none) = (&self.all[from..], c.taker.is_none());
        let refused = |h| none || self.refused.has(h);
        let light = Seen { window: 0, at: near.at, taken: false };
        let found = live::behind(below, &near, refused).unwrap_or_else(|| vec![light]);
        if self.windows != found {
            (self.windows, self.fresh) = (found, true);
        }
        let mut want: Vec<Seen> = self.windows.iter().filter(|w| w.taken).copied().collect();
        if self.held.is_some() {
            // It may get to any of them in a moment, and their first picture takes some time.
            let whole = Zone { at: rect(m.x as f32, m.y as f32, m.w as f32, m.h as f32), hole: None };
            for w in live::behind(below, &whole, refused).unwrap_or_default().into_iter().filter(|w| w.taken) {
                if want.len() < live::MOST && !want.iter().any(|o| o.window == w.window) {
                    want.push(w);
                }
            }
        }
        c.shots.retain(|s| want.iter().any(|w| w.window == s.window));
        for s in &mut c.shots {
            s.at = want.iter().find(|w| w.window == s.window).map_or(s.at, |w| w.at);
        }
        if let (Some(w), Some(taker)) = (want.iter().find(|w| !c.shots.iter().any(|s| s.window == w.window)), &c.taker) {
            let thread = self.thread;
            let tell = move |o| {
                let m = if matches!(o, Order::Picture) { PICTURE } else { WINDOWS };
                let _ = unsafe { PostThreadMessageW(thread, m, WPARAM(0), LPARAM(0)) };
            };
            match Shot::new(taker, w.window, w.at, tell) {
                Ok(s) => c.shots.push(s),
                Err(e) if pace::lost(&c.stage.lens.device) => return Err(e),
                // One that has just been closed, or one Windows keeps to itself.
                Err(e) => {
                    say(&format!("a window cannot be taken: {e}"));
                    self.refused.add(w.window, Instant::now(), live::REFUSED);
                }
            }
            // One at a time: meanwhile ours may have moved on. The next one follows at once.
            self.aim = true;
        }
        Ok(())
    }
    /// Take the pictures that have come, and find out whether they matter.
    fn take(&mut self, r: Rect, m: &util::Monitor, now: Instant) -> Result<()> {
        let near = zone(r, &self.cut(), m).0;
        let Some(c) = &mut self.card else { return Ok(()) };
        let Some(taker) = &c.taker else { return Ok(()) };
        let step = c.stage.pace.rhythm.step();
        let mut bad = vec![];
        for x in &mut c.shots {
            let news = match x.update(taker) {
                Ok(n) => n,
                Err(e) if pace::lost(&c.stage.lens.device) => return Err(e),
                Err(e) => {
                    say(&format!("a window sends pictures that cannot be used: {e}"));
                    bad.push(x.window);
                    continue;
                }
            };
            let seen = self.windows.iter().any(|w| w.taken && w.window == x.window);
            let here = seen
                && match &news {
                    live::News::None => false,
                    live::News::There(v) => v.iter().any(|r| near.touches(r)),
                    live::News::All => true,
                };
            self.fresh |= here;
            if seen && matches!(news, live::News::All) {
                // It may have another size, and nobody says so of a window that is not in front.
                self.aim |= self.all.iter_mut().filter(|t| t.window == x.window).any(|t| t.look());
            }
            if !matches!(news, live::News::None) {
                x.idle = if here { 0 } else { x.idle.saturating_add(1) };
                if seen && !here {
                    self.doubt.get_or_insert(now);
                }
            }
            // Windows need not make more of them than we can use.
            x.slow(if x.idle > live::ELSEWHERE || !seen { step.max(live::SELDOM) } else { step });
        }
        for h in bad {
            self.refused.add(h, now, live::REFUSED);
            self.aim = true;
        }
        Ok(())
    }
    /// Draw the frame if anything in it has changed, or see to it that this is done as soon as the card has time.
    fn draw(&mut self) -> Result<()> {
        let now = Instant::now();
        let sure = self.doubt.is_some_and(|t| t + live::SURE <= now);
        if !(self.fresh || self.pending || sure) || self.drawn.is_none() && self.held.is_none() && self.look.is_some() {
            return Ok(());
        }
        let (Some(r), Some(m)) = (wants(self.target), self.monitor()) else { return Ok(()) };
        let Some(c) = &mut self.card else { return Ok(()) };
        if let Some(t) = c.stage.pace.wait(now) {
            self.early = Some(now + t);
            self.too_slow(now);
            return Ok(());
        }
        (self.early, self.pending) = (None, false);
        self.take(r, &m, now)?;
        if sure {
            (self.doubt, self.fresh) = (None, true);
        }
        if !self.fresh {
            return Ok(());
        }
        let style = self.style();
        let (tight, cut) = zone(r, &style.cut, &m);
        let Some(c) = &mut self.card else { return Ok(()) };
        if c.ground.as_ref().is_none_or(|g| g.monitor != m.id) {
            // It is on its way. Until then there is nothing to be seen in the glass.
            let Some((_, wall)) = self.walls.iter().find(|w| w.0 == m.id) else { return Ok(()) };
            c.found(&m, wall)?;
            self.glanced = None;
            if self.drawn.is_some() {
                self.look.get_or_insert(now + SETTLED);
            }
        }
        // One that has just come sends its first picture in a moment.
        let there = |w: &Seen| c.shots.iter().any(|s| s.window == w.window && s.last.is_some());
        if self.windows.iter().any(|w| w.taken && tight.touches(&w.at) && !there(w)) {
            return Ok(());
        }
        c.stage.pace.begin();
        c.prepare(&roomy(&tight, &m), &self.windows, &m, &cut)?;
        if self.dark.is_none() {
            // Nobody should see it turn right at the start.
            self.bright = Some(now);
            self.shade(true)?;
        }
        let dark = self.dark.unwrap_or(style.dark);
        let part = self.turned.map_or(1.0, |t| (now - t).as_secs_f32() / SHIFT.as_secs_f32());
        let wide = thick(&style.cut, m.scale);
        let outer = r.inset(-wide, -wide);
        let pane = Pane { glass: outer, radius: CORNER * m.scale + wide, hole: None, scale: m.scale, over: 0.0 };
        let pal = |dark: bool| Palette { cut, ..style.pals[dark as usize] };
        let Some(Card { stage, blurred: Some(scene), .. }) = &mut self.card else { return Ok(()) };
        let hole = (r.inset(JOIN, JOIN), (CORNER * m.scale - JOIN).max(0.0));
        let done = stage.draw(outer, hole, self.held.is_some(), |lens, to| {
            let at = (outer.x, outer.y);
            if part < 1.0 {
                lens.ring(to, at, &pane, scene, &pal(!dark), 1.0);
                lens.ring(to, at, &pane, scene, &pal(dark), part * part * (3.0 - 2.0 * part));
            } else {
                lens.ring(to, at, &pane, scene, &pal(dark), 1.0);
            }
        })?;
        unsafe { stage.lens.device.GetDeviceRemovedReason()? };
        stage.above(hwnd(self.target));
        let (work, step) = (stage.pace.rhythm.work, stage.pace.rhythm.step());
        if !done {
            // The desktop has not shown the ones before yet. This one is drawn again in a moment, with whatever is new by then.
            self.early = Some(now + step);
            return Ok(());
        }
        // There is another step to come while it turns.
        (self.fresh, self.doubt) = (part < 1.0, None);
        self.early = self.fresh.then_some(now + step);
        if self.drawn.replace(r).is_none() && self.held.is_none() {
            // Then there is time for the desktop.
            self.soon(SETTLED);
        }
        self.tally.drawn += 1;
        self.failed = 0;
        self.bright.get_or_insert(now + live::TELL);
        self.film.picture(now, work);
        self.fine = Some((self.fine.take().map_or_else(Fine::new, |f| f.0), now));
        crate::fuse::stir();
        Ok(())
    }
    /// A window that is dragged along must not wait for its frame.
    fn too_slow(&mut self, now: Instant) {
        let Some(c) = &self.card else { return };
        let step = c.stage.pace.rhythm.step();
        self.tally.step = self.tally.step.max(step.as_millis());
        // One picture that took long says little: something else may just have begun.
        let (since, drawn) = *self.busy.get_or_insert((now, self.tally.drawn));
        if step <= SLOW {
            self.busy = None;
        } else if self.held.is_some() && now - since > ENOUGH && self.tally.drawn >= drawn + 2 {
            say("the graphics card is busy: no frame until the window is let go");
            self.vanish();
            self.away = true;
        }
    }
    /// Light or dark glass, whichever goes with what is behind it. That is looked up now and then while it changes, and `wait` is
    /// whether to wait for the card.
    fn shade(&mut self, wait: bool) -> Result<()> {
        let now = Instant::now();
        if !self.asked_bright && self.bright.is_none_or(|t| t > now) {
            return Ok(());
        }
        let style = self.style();
        let was = self.dark.unwrap_or(style.dark);
        let mut new = style.dark;
        if style.adapt {
            let when = self.bright.take();
            let (Some(r), Some(m)) = (wants(self.target), self.monitor()) else { return Ok(()) };
            let Some(c) = &mut self.card else { return Ok(()) };
            let (Some(b), Some(scene)) = (&c.behind, &c.blurred) else { return Ok(()) };
            if c.small.is_none() {
                c.small = Some(Small::new(&c.stage.lens, (DOTS, DOTS))?);
            }
            let Some(small) = &c.small else { return Ok(()) };
            if when.is_some_and(|t| t <= now) && !self.asked_bright {
                b.shrink(&c.stage.lens, small);
                self.asked_bright = true;
            }
            let Some(px) = small.answer(&c.stage.lens, wait)? else {
                self.bright = when;
                return Ok(());
            };
            self.asked_bright = false;
            new = brightness(&px, scene.at, r, thick(&style.cut, m.scale).max(12.0 * m.scale)).map_or(was, |light| Palette::suits_dark(light, style.dark, was));
        } else {
            (self.bright, self.asked_bright) = (None, false);
        }
        if self.dark == Some(new) {
            return Ok(());
        }
        // It does not go to and fro. But somebody who changes the settings wants to see it at once.
        if let Some(t) = self.turned.filter(|t| style.adapt && t.elapsed() < STAY) {
            self.bright = Some(t + STAY);
            return Ok(());
        }
        // Nobody sees the first one turn.
        self.turned = self.drawn.and(self.dark).map(|_| now);
        (self.dark, self.fresh) = (Some(new), true);
        if !wait {
            self.early = Some(now);
        }
        Ok(())
    }
}
/// Hand something over to the thread of the frame, and wake it.
fn tell(thread: u32, to: &Sender<Fetched>, f: Fetched) {
    if to.send(f).is_ok() {
        let _ = unsafe { PostThreadMessageW(thread, ARRIVED, WPARAM(0), LPARAM(0)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: i32) -> util::Monitor {
        util::Monitor { id: 1, name: String::new(), x, y: 0, w: 1600, h: 900, scale: 1.0, primary: true }
    }
    #[test]
    fn the_last_that_was_done_to_a_window_counts() {
        let does = |e| unsafe { hook(HWINEVENTHOOK::default(), e, hwnd(7), OBJID_WINDOW.0, 0, 0, 0) };
        NEWS.take();
        does(EVENT_SYSTEM_MOVESIZEEND);
        does(EVENT_SYSTEM_MOVESIZESTART);
        let n = NEWS.take();
        assert_eq!((n.grabbed, n.dropped), (7, 0), "let go and taken again");
        does(EVENT_SYSTEM_MOVESIZESTART);
        does(EVENT_SYSTEM_MOVESIZEEND);
        let n = NEWS.take();
        assert_eq!((n.grabbed, n.dropped), (7, 7), "only touched");
    }
    #[test]
    fn nothing_is_made_anew_while_a_window_grows_a_little() {
        assert_eq!(room((64, 64), (500, 300), false), (512, 384));
        assert_eq!(room((512, 384), (512, 301), true), (512, 384));
        assert_eq!(room((512, 384), (513, 200), true), (640, 384), "by hand it never gets smaller");
        assert_eq!(room((640, 384), (513, 200), false), (640, 256), "but it does in the end");
        let m = screen(-1600);
        let of = |r: Rect| {
            let tight = zone(r, &Cut { wide: 14.0, ..Cut::USUAL }, &m).0;
            let z = roomy(&tight, &m);
            assert!(z.at.x <= tight.at.x && z.at.y <= tight.at.y && z.at.right() >= tight.at.right() && z.at.bottom() >= tight.at.bottom(), "{z:?} {tight:?}");
            assert!(z.at.x >= -1600.0 && z.at.y >= 0.0 && z.at.right() <= 0.0 && z.at.bottom() <= 900.0, "nothing beyond the screen: {z:?}");
            (z.at.w, z.at.h)
        };
        assert_eq!(of(rect(-1000.0, 200.0, 420.0, 330.0)), of(rect(-1000.0, 200.0, 430.0, 340.0)));
        assert_eq!(of(rect(-1700.0, -50.0, 420.0, 330.0)), of(rect(-300.0, 800.0, 420.0, 330.0)));
        assert_eq!(of(rect(-1590.0, 5.0, 1580.0, 890.0)), (1600.0, 900.0));
    }
    #[test]
    fn only_the_desktop_is_kept_of_the_screen() {
        let mut p = Pixels { w: 10, h: 6, bgra: [9, 9, 9, 0].repeat(60) };
        // One hangs over the left edge, one is on another screen.
        bare(&mut p, (100, 0), &[rect(95.0, 1.0, 8.0, 3.0), rect(300.0, 0.0, 50.0, 50.0), Rect::default()]);
        let at = |x: usize, y: usize| &p.bgra[(y * 10 + x) * 4..][..4];
        assert_eq!((at(0, 1), at(2, 3)), (&[0; 4][..], &[0; 4][..]));
        assert_eq!((at(3, 1), at(0, 0), at(2, 4), at(9, 5)), (&[9, 9, 9, 255][..], &[9, 9, 9, 255][..], &[9, 9, 9, 255][..], &[9, 9, 9, 255][..]));
    }
    #[test]
    fn it_is_as_bright_as_what_is_around_the_window() {
        let (at, r) = (rect(0.0, 0.0, 640.0, 640.0), rect(100.0, 100.0, 440.0, 440.0));
        let px = |f: &dyn Fn(f32, f32) -> [u8; 4]| (0..DOTS * DOTS).flat_map(|i| f((i % DOTS) as f32 * 10.0 + 5.0, (i / DOTS) as f32 * 10.0 + 5.0)).collect::<Vec<u8>>();
        let inside = |x: f32, y: f32| (100.0..540.0).contains(&x) && (100.0..540.0).contains(&y);
        // The window itself does not count, nor what is far away from it.
        let near = |x: f32, y: f32| (86.0..554.0).contains(&x) && (86.0..554.0).contains(&y);
        let white = px(&|x, y| if near(x, y) && !inside(x, y) { [255; 4] } else { [0, 0, 0, 255] });
        assert!(brightness(&white, at, r, 14.0).unwrap() > 0.99);
        assert!(brightness(&px(&|_, _| [0; 4]), at, r, 14.0).is_none(), "nothing is known of it");
    }
    /// The whole way of a picture but for the windows, which nobody can take here.
    #[test]
    fn the_glass_lies_around_the_window_and_shows_what_is_behind() {
        let m = screen(1600);
        let Ok(mut c) = Card::new(0) else { return println!("not here") };
        // Blue on the left and orange on the right.
        let wall = Pixels { w: 800, h: 450, bgra: (0..800 * 450).flat_map(|i| if i % 800 < 400 { [200, 60, 20, 255] } else { [20, 120, 230, 255] }).collect() };
        c.found(&m, &wall).unwrap();
        let r = rect(2000.0, 200.0, 800.0, 400.0);
        let mut drawn = |cut: Cut, windows: &[Seen]| {
            let (tight, inner) = zone(r, &cut, &m);
            c.prepare(&roomy(&tight, &m), windows, &m, &inner).unwrap();
            let wide = thick(&cut, 1.0);
            let outer = r.inset(-wide, -wide);
            let out = c.stage.lens.canvas(outer.w as u32, outer.h as u32).unwrap();
            let to = c.stage.lens.target(&out).unwrap();
            c.stage.lens.clear(&to);
            let pal = Palette { cut: inner, ..Palette::new(true, smooth_core::color::rgb(0x3080f0), 0.0) };
            let pane = Pane { glass: outer, radius: CORNER + wide, hole: None, scale: 1.0, over: 0.0 };
            c.stage.lens.ring(&to, (outer.x, outer.y), &pane, c.blurred.as_ref().unwrap(), &pal, 1.0);
            let px = c.stage.lens.read(&out).unwrap();
            // As it lies around the window: 0 is the first point of that.
            move |x: i32, y: i32| <[u8; 4]>::try_from(&px[(((y + wide as i32) * outer.w as i32 + x + wide as i32) * 4) as usize..][..4]).unwrap()
        };
        for wide in [6.0, 14.0, 40.0] {
            let at = drawn(Cut { wide, ..Cut::USUAL }, &[]);
            for d in 1..wide as i32 {
                assert_eq!((at(-d, 200)[3], at(200, -d)[3]), (255, 255), "glass from the outline to the window, {d} of {wide}");
            }
            assert_eq!((at(2, 200), at(200, 2), at(400, 200)), ([0; 4], [0; 4], [0; 4]), "and nothing of it on the window");
            let (left, right) = (at(-3, 200), at(802, 200));
            assert!(left[0] > left[2] + 40 && right[2] > right[0] + 40, "each side shows its own colour: {left:?} {right:?}");
            assert_eq!(at(-(wide as i32), -(wide as i32)), [0; 4], "it has round corners");
        }
        // Nothing is known of the window on the left: there is only light, but the other side is as before.
        let cut = Cut { wide: 14.0, ..Cut::USUAL };
        let (all, some) = (drawn(cut, &[]), drawn(cut, &[Seen { window: 5, at: rect(1600.0, 0.0, 700.0, 900.0), taken: false }]));
        assert_eq!(all(805, 200), some(805, 200));
        assert!(some(-5, 200)[3] < 128, "{:?}", some(-5, 200));
        // The desktop is seen with its icons as soon as somebody has looked.
        let mut seen = Pixels { w: 1600, h: 900, bgra: [255; 4].repeat(1600 * 900) };
        bare(&mut seen, (1600, 0), &[rect(2300.0, 0.0, 900.0, 900.0)]);
        {
            let lens = &c.stage.lens;
            lens.lay(&lens.view(&lens.upload(1600, 900, &seen.bgra).unwrap()).unwrap(), &c.ground.as_ref().unwrap().to, (0, 0), rect(0.0, 0.0, 1600.0, 900.0), [1.0; 2]);
        }
        let small = Small::new(&c.stage.lens, (DOTS, DOTS)).unwrap();
        c.prepare(&roomy(&zone(r, &cut, &m).0, &m), &[], &m, &cut).unwrap();
        c.behind.as_ref().unwrap().shrink(&c.stage.lens, &small);
        let px = small.answer(&c.stage.lens, true).unwrap().unwrap();
        let dot = |x: usize, y: usize| &px[(y * DOTS as usize + x) * 4..][..4];
        assert!(dot(1, 32).iter().all(|v| *v > 250), "white where nothing lay on it: {:?}", dot(1, 32));
        assert!(dot(62, 32)[2] > 200 && dot(62, 32)[0] < 60, "and the wallpaper elsewhere: {:?}", dot(62, 32));
    }
}
