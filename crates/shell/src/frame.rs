//! A frame of glass around the window in use, whoever it belongs to. It is a window of our own that lies around the other one and
//! lets every click through; the other program is never touched. It has a thread to itself and does nothing there until
//! something moves.
//!
//! What lies behind a window cannot be seen on the screen, because the window is in the way. The light bends inwards, so the
//! glass needs a little of it all the same: there the surroundings are mirrored at the edge of the window. While
//! the window is being moved, one picture of the whole screen serves until it is let go. What the window covers in it is put
//! together from the desktop picture and one picture of each window below.
use crate::jobs::{Link, Msg};
use crate::overlay::SHIFT;
use crate::pace::{self, Pace};
use smooth_compose::lens::{bands, Lens, Pane, Scene};
use smooth_core::color::Palette;
use smooth_core::{rect, Rect};
use smooth_platform::image::{self, Pixels};
use smooth_platform::util::{self, hwnd, id};
use smooth_platform::{wallpaper, wins};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::DirectXPixelFormat;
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
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Width of the glass, in units of the interface.
const WIDE: f32 = 14.0;
/// The corners of a window in Windows 11.
const CORNER: f32 = 8.0;
/// How far around the frame it looks, in units: as far as the light is bent and the picture blurred.
const AROUND: f32 = 48.0;
/// Something may change behind the glass while another window is there.
const AGAIN: Duration = Duration::from_secs(2);
/// While nothing does, it looks ever less often, down to this.
const SELDOM: Duration = Duration::from_secs(16);
/// How long the windows below may take to send a picture, and how often to ask.
const PATIENCE: Duration = Duration::from_millis(500);
const ASK: Duration = Duration::from_millis(8);
/// More windows below than this are not worth it.
const MOST: usize = 6;
/// Where the graphics card is so busy that pictures come less often than this, the frame stays away until the window is let go.
const SLOW: Duration = Duration::from_millis(100);
/// And how long that has to go on.
const ENOUGH: Duration = Duration::from_millis(400);
/// Glass that turned light or dark stays so for a while.
const STAY: Duration = Duration::from_secs(2);
/// How many times as long as it draws the card is left alone by the frame.
const REST: u32 = 8;
/// After the last step of a window that moves by itself.
const SETTLED: Duration = Duration::from_millis(90);

/// What the settings say.
#[derive(Clone, Copy, PartialEq)]
pub struct Style {
    /// For light glass and for dark.
    pub pals: [Palette; 2],
    pub dark: bool,
    pub adapt: bool,
    /// In units of the interface.
    pub blur: f32,
}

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
    /// Whether Windows can leave the frame out of a picture of the screen, once that is known.
    unseen: Cell<Option<bool>>,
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
        let pace = Pace::new(&device, REST)?;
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
                    BufferCount: 2,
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
        Ok(Stage { window, lens, pace, card: card_of(monitor), show, to: None, size, unseen: Cell::new(None) })
    }

    /// Draw the glass and put it on the screen at `outer`. `pals`: its colours, each over the one before and how much it hides of that.
    fn draw(&mut self, outer: Rect, pane: &Pane, scene: &Scene, pals: &[(&Palette, f32)]) -> Result<()> {
        let size = (outer.w as u32, outer.h as u32);
        let resized = self.size != size;
        if resized {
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
        let Some(to) = &self.to else { return Ok(()) };
        self.pace.begin();
        self.lens.clear(to);
        for (pal, fade) in pals {
            self.lens.glass_at(to, (outer.x, outer.y), pane, scene, pal, *fade);
        }
        match &self.show {
            Show::Card { chain, dev, sides, .. } => {
                // Not waiting for the screen: the window moves now, and its picture with it.
                self.pace.mark("frame, optics");
                self.pace.end();
                unsafe { chain.Present(0, DXGI_PRESENT(0)).ok()? };
                if resized {
                    let hole = pane.hole.map(|(h, r)| (h.offset(-outer.x, -outer.y), r));
                    for (v, b) in sides.iter().zip(bands(rect(0.0, 0.0, outer.w, outer.h), hole)) {
                        unsafe { v.SetClip2(&D2D_RECT_F { left: b.x, top: b.y, right: b.right(), bottom: b.bottom() })? };
                    }
                    unsafe { dev.Commit()? };
                }
                self.place(outer)
            }
            Show::Memory(t) => {
                let px = self.lens.read(t);
                self.pace.end();
                let px = px?;
                self.place(outer)?;
                unsafe { layered(self.window, size, &px) }
            }
        }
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
    /// What a part of the screen shows without the frame.
    fn behind(&self, r: Rect) -> Option<Pixels> {
        unsafe {
            let shown = self.shown();
            let excluded = shown && SetWindowDisplayAffinity(self.window, WDA_EXCLUDEFROMCAPTURE).is_ok();
            if shown && self.unseen.replace(Some(excluded)) != Some(excluded) {
                say(if excluded { "left out of pictures of the screen" } else { "hidden while the screen is looked at" });
            }
            if shown && !excluded {
                // Older versions of Windows cannot leave it out, so it goes away for a moment. Drawing brings it back.
                self.hide();
            }
            if shown {
                // The next frame may already be on its way.
                let _ = DwmFlush();
                let _ = DwmFlush();
            }
            let p = image::screen(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
            if excluded {
                let _ = SetWindowDisplayAffinity(self.window, WDA_NONE);
            }
            p
        }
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
/// Whether what is below shows through a window. Its picture would hide that.
unsafe fn see_through(w: HWND) -> bool {
    unsafe {
        let ex = WINDOW_EX_STYLE(GetWindowLongW(w, GWL_EXSTYLE) as u32);
        let (mut alpha, mut how) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        let solid = || GetLayeredWindowAttributes(w, None, Some(&mut alpha), Some(&mut how)).is_ok() && how == LWA_ALPHA && alpha == 255;
        ex.contains(WS_EX_TRANSPARENT) || ex.contains(WS_EX_LAYERED) && !{ solid }()
    }
}
/// The windows that lie in `area` below this one, from the top, down to one that covers all of it.
fn below(h: isize, area: Rect) -> Vec<(isize, Rect)> {
    let mut found = vec![];
    unsafe {
        let mut w = hwnd(h);
        for _ in 0..500 {
            w = match GetWindow(w, GW_HWNDNEXT) {
                Ok(n) if !n.is_invalid() => n,
                _ => break,
            };
            if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || see_through(w) {
                continue;
            }
            let mut b = [0u16; 16];
            let n = GetClassNameW(w, &mut b).max(0) as usize;
            // The desktop. Its picture is known.
            if matches!(String::from_utf16_lossy(&b[..n]).as_str(), "Progman" | "WorkerW") {
                continue;
            }
            let mut hidden = 0u32;
            let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut hidden as *mut _ as _, 4);
            let Some(q) = wins::seen(id(w), MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST).0 as isize) else { continue };
            if hidden != 0 || q.w < 2.0 || q.h < 2.0 || common(q, area).is_none() {
                continue;
            }
            found.push((id(w), q));
            if found.len() == MOST || q.x <= area.x && q.y <= area.y && q.right() >= area.right() && q.bottom() >= area.bottom() {
                break;
            }
        }
    }
    found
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
/// The smallest that holds both.
fn both(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    rect(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}
/// A window without its round corners, `c` wide. In its picture there is nothing in them, which would be black.
fn solid(r: Rect, c: f32) -> [Rect; 3] {
    let c = c.ceil().min(r.w / 2.0).min(r.h / 2.0).floor();
    [rect(r.x + c, r.y, r.w - 2.0 * c, r.h), rect(r.x, r.y + c, c, r.h - 2.0 * c), rect(r.right() - c, r.y + c, c, r.h - 2.0 * c)]
}
fn common(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (w, h) = (a.right().min(b.right()) - x, a.bottom().min(b.bottom()) - y);
    (w >= 1.0 && h >= 1.0).then(|| rect(x, y, w, h))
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

/// One picture of a window, as the system draws it, also where others cover it.
struct Still {
    at: Rect,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    got: Option<(Direct3D11CaptureFrame, ID3D11Texture2D)>,
}
impl Drop for Still {
    fn drop(&mut self) {
        self.got = None;
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
impl Still {
    fn ask(device: &ID3D11Device, window: isize, at: Rect) -> Result<Still> {
        unsafe {
            // It does not want to be seen in pictures.
            let mut hides = 0;
            if GetWindowDisplayAffinity(hwnd(window), &mut hides).is_ok() && hides != 0 {
                return Err(Error::empty());
            }
            let taker: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let item: GraphicsCaptureItem = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForWindow(hwnd(window))?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&taker, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, item.Size()?)?;
            let session = pool.CreateCaptureSession(&item)?;
            session.SetIsCursorCaptureEnabled(false)?;
            // Rather nothing than a yellow line around the window.
            session.SetIsBorderRequired(false)?;
            session.StartCapture()?;
            Ok(Still { at, pool, session, got: None })
        }
    }
    /// Whether the picture is there. After the first it takes no more.
    fn came(&mut self) -> bool {
        if self.got.is_none() {
            let take = || -> Result<_> {
                let f = self.pool.TryGetNextFrame()?;
                let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                let t = unsafe { access.GetInterface::<ID3D11Texture2D>()? };
                Ok((f, t))
            };
            if let Ok(got) = take() {
                self.got = Some(got);
                let _ = self.session.Close();
            }
        }
        self.got.is_some()
    }
}
/// The box to take from a picture of `(w, h)` points that shows what is at `from`, for the part `r` of the screen.
fn cut(from: Rect, r: Rect, (w, h): (u32, u32)) -> Option<(D3D11_BOX, Rect)> {
    let r = common(rect(from.x, from.y, from.w.min(w as f32), from.h.min(h as f32)), r)?;
    let (x, y) = ((r.x - from.x) as u32, (r.y - from.y) as u32);
    Some((D3D11_BOX { left: x, top: y, front: 0, right: x + r.w as u32, bottom: y + r.h as u32, back: 1 }, r))
}
/// Copy the part `r` of the screen from one texture to another, each showing what is at its place.
fn copy(cx: &ID3D11DeviceContext, (from, from_at): (&ID3D11Texture2D, Rect), (to, to_at): (&ID3D11Texture2D, Rect), r: Rect) {
    let mut d = D3D11_TEXTURE2D_DESC::default();
    unsafe { from.GetDesc(&mut d) };
    let Some((b, r)) = common(r, to_at).and_then(|r| cut(from_at, r, (d.Width, d.Height))) else { return };
    unsafe { cx.CopySubresourceRegion(to, 0, (r.x - to_at.x) as u32, (r.y - to_at.y) as u32, 0, from, 0, Some(&b)) };
}

/// Mirror what is around `(l, t, r, b)` into it, up to `reach` points deep.
fn mirror(p: &mut Pixels, (l, t, r, b): (i32, i32, i32, i32), reach: i32) {
    let (w, h) = (p.w as i32, p.h as i32);
    let (l, t, r, b) = (l.max(0), t.max(0), r.min(w), b.min(h));
    // From a side with nothing beyond it, such as the edge of the screen, there is nothing to take.
    let room = [l, t, w - r, h - b];
    if r <= l || b <= t || room.iter().all(|v| *v < 4) {
        return;
    }
    for y in t..b {
        let shallow = y - t < reach || b - 1 - y < reach;
        let mut x = l;
        while x < r {
            if !shallow && x == l + reach && x < r - reach {
                x = r - reach;
            }
            let deep = [x - l, y - t, r - 1 - x, b - 1 - y];
            let (side, d) = (0..4).filter(|i| room[*i] >= 4).map(|i| (i, deep[i])).min_by_key(|v| v.1).unwrap_or((0, 0));
            let back = d.min(room[side] - 1);
            let (sx, sy) = match side {
                0 => (l - 1 - back, y),
                1 => (x, t - 1 - back),
                2 => (r + back, y),
                _ => (x, b + back),
            };
            let (from, to) = (((sy * w + sx) * 4) as usize, ((y * w + x) * 4) as usize);
            p.bgra.copy_within(from..from + 4, to);
            x += 1;
        }
    }
}
/// A number that changes with the picture around `(l, t, r, b)`; what is inside does not count.
fn print(p: &Pixels, (l, t, r, b): (i32, i32, i32, i32)) -> u64 {
    let w = p.w as i32;
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |px: &[u8]| {
        for c in px.as_chunks::<4>().0 {
            sum = (sum ^ u32::from_le_bytes(*c) as u64).wrapping_mul(0x100_0000_01b3);
        }
    };
    for (y, row) in p.bgra.chunks((w * 4) as usize).enumerate() {
        if (y as i32) < t || y as i32 >= b {
            add(row);
        } else {
            add(&row[..(l.clamp(0, w) * 4) as usize]);
            add(&row[(r.clamp(0, w) * 4) as usize..]);
        }
    }
    sum
}
/// How bright a picture is around a window, 0–1.
fn brightness(p: &Pixels, (l, t, r, b): (i32, i32, i32, i32)) -> f32 {
    let (w, h) = (p.w as i32, p.h as i32);
    let (mut sum, mut n) = (0.0, 0.0f32);
    for i in 0..64 {
        let (x, y) = (l + (r - l) * i / 63, t + (b - t) * i / 63);
        for (x, y) in [(x, t - 6), (x, b + 6), (l - 6, y), (r + 6, y)] {
            if x >= 0 && y >= 0 && x < w && y < h {
                let c = &p.bgra[((y * w + x) * 4) as usize..][..3];
                let v = |i: usize| c[i] as f32 / 255.0;
                sum += smooth_core::color::Color { r: v(2), g: v(1), b: v(0), a: 1.0 }.luminance();
                n += 1.0;
            }
        }
    }
    sum / n.max(1.0)
}

/// How one move by hand went, for the notes.
#[derive(Default)]
struct Tally {
    moves: u32,
    drawn: u32,
    /// The longest it took the frame to follow, and the longest time between two pictures, in ms.
    late: u32,
    step: u128,
    /// Windows below, the ones that let a picture be taken, and the pictures that came, the last after so many ms.
    below: (usize, usize, usize),
    came: u128,
}
struct Work {
    style: Arc<Mutex<Style>>,
    stage: Option<Stage>,
    scene: Option<Scene>,
    /// The window it is around, where that was when last drawn, and the screen it is on.
    target: isize,
    drawn: Option<Rect>,
    monitor: Option<util::Monitor>,
    dark: Option<bool>,
    /// When it turned light or dark the last time.
    turned: Option<Instant>,
    /// The picture behind, as a number.
    was: Option<u64>,
    /// Being moved or resized by hand.
    held: bool,
    /// When to look at what is behind again.
    look: Option<Instant>,
    heard: Option<HWINEVENTHOOK>,
    wallpaper: Option<(isize, Pixels)>,
    /// The whole screen as it was when the window was taken hold of, and where that shows it.
    canvas: Option<(ID3D11Texture2D, Rect)>,
    /// Pictures still to come for it: the part they belong in, and until when to wait.
    stills: Vec<Still>,
    gap: Rect,
    /// When they were asked for, and the monitor all this is about.
    sent: Option<Instant>,
    on: isize,
    tally: Tally,
    /// Look once more, although there is nothing that could change.
    more: bool,
    patience: Option<Instant>,
    /// When to draw again, because it was too early for that before.
    redraw: Option<Instant>,
    /// Not to be seen until the window is let go.
    away: bool,
    /// Since when the card has been too slow, and how many pictures there were by then.
    busy: Option<(Instant, u32)>,
    /// The monitor whose graphics card was last asked for.
    asked: isize,
    again: Duration,
    /// Do not try again and again where it does not work.
    failed: u32,
}

impl Work {
    fn run(style: Arc<Mutex<Style>>, link: &Link) -> Result<()> {
        let mut w = Work {
            style,
            stage: None,
            scene: None,
            target: 0,
            drawn: None,
            monitor: None,
            dark: None,
            turned: None,
            was: None,
            held: false,
            look: None,
            heard: None,
            wallpaper: None,
            canvas: None,
            stills: vec![],
            gap: Rect::default(),
            sent: None,
            on: 0,
            tally: Tally::default(),
            more: false,
            patience: None,
            redraw: None,
            away: false,
            busy: None,
            asked: 0,
            again: AGAIN,
            failed: 0,
        };
        // Nobody is asked anything: this only says that pictures of single windows are wanted without a line around them.
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|a| a.join());
        unsafe {
            // It sleeps nearly always. When it does not, it has to keep up with somebody's hand.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
        w.asked = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY).0 as isize };
        w.stage = Some(Stage::new(w.asked)?);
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
                let lost = self.stage.as_ref().is_some_and(|s| pace::lost(&s.lens.device));
                self.forget();
                self.stage = None;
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
                self.stage = Stage::new(self.asked).ok();
                self.look = Some(Instant::now());
                if self.stage.is_none() {
                    return;
                }
            }
            let ask = self.patience.map(|_| Instant::now() + ASK);
            let wait = [self.look, self.redraw, ask].into_iter().flatten().min().map_or(INFINITE, |t| t.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as u32);
            unsafe { MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        }
    }

    fn act(&mut self, n: News) -> Result<()> {
        if n.desktop {
            self.wallpaper = None;
            self.monitor = None;
            self.was = None;
            // A monitor may be connected to another card now, and the desktop takes a while to go over into the next picture.
            (self.asked, self.more, self.again) = (0, true, AGAIN);
            self.soon(SETTLED);
        }
        if n.style {
            self.was = None;
            self.soon(Duration::ZERO);
        }
        if n.gone {
            self.vanish();
        }
        let before = self.target;
        if n.front {
            self.front();
        }
        if self.target == 0 {
            return Ok(());
        }
        if n.grabbed == self.target {
            (self.held, self.away, self.busy, self.tally) = (true, false, None, Tally::default());
            self.whole()?;
        }
        if n.dropped == self.target {
            if self.held {
                self.told();
            }
            (self.held, self.away, self.busy) = (false, false, None);
            self.soon(Duration::ZERO);
        }
        if n.moved && self.target == before {
            self.moved()?;
            if self.held {
                self.tally.moves += 1;
                self.tally.late = self.tally.late.max(unsafe { GetTickCount() }.wrapping_sub(n.since));
            }
        }
        self.arrived()?;
        if self.redraw.is_some_and(|t| t <= Instant::now()) {
            self.redraw = None;
            match wants(self.target) {
                Some(_) if self.crossed() => self.whole()?,
                Some(r) => self.draw(r)?,
                None => {}
            }
        }
        if self.look.is_some_and(|t| t <= Instant::now()) {
            self.look = None;
            if !self.held {
                self.look()?;
            }
        }
        Ok(())
    }
    /// Everything that was known about the window and what is behind it.
    fn forget(&mut self) {
        self.stills.clear();
        (self.scene, self.drawn, self.was, self.canvas, self.patience, self.redraw) = (None, None, None, None, None, None);
    }
    /// Out of sight, for now.
    fn vanish(&mut self) {
        if let Some(s) = &self.stage {
            s.hide();
        }
        (self.drawn, self.redraw) = (None, None);
        if !self.held {
            // What was below then need not be there when it comes back.
            self.stills.clear();
            (self.canvas, self.patience) = (None, None);
        }
    }
    /// For the notes. Only numbers.
    fn told(&self) {
        let t = &self.tally;
        let away = if self.away { ", hidden at the end" } else { "" };
        say(&format!(
            "moved: {} steps, {} pictures up to {} ms apart, at most {} ms late; {} windows below, {} asked, {} came in {} ms{away}",
            t.moves, t.drawn, t.step, t.late, t.below.0, t.below.1, t.below.2, t.came
        ));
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
            if let Some(s) = self.stage.as_ref().filter(|s| s.shown()) {
                s.above(hwnd(h));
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
        if let Some(s) = &self.stage {
            s.hide();
        }
        if let Some(f) = self.heard.take() {
            unsafe {
                let _ = UnhookWinEvent(f);
            }
        }
        AROUND_WHOM.set(0);
        self.forget();
        (self.target, self.look, self.held, self.away, self.again, self.turned) = (0, None, false, false, AGAIN, None);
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
        if self.crossed() {
            return self.whole();
        }
        // A maximised window that is pulled away from the top has no frame yet.
        if self.drawn != Some(r) && (self.held || self.drawn.is_some()) {
            // The window first, which costs nothing. What is seen in it may follow when the card has time.
            self.again = AGAIN;
            self.follow(r)?;
            self.draw(r)?;
        } else if let Some(s) = self.stage.as_ref().filter(|s| s.shown()) {
            s.above(hwnd(self.target));
            return Ok(());
        }
        if !self.held {
            self.soon(SETTLED);
        }
        Ok(())
    }
    fn follow(&mut self, r: Rect) -> Result<()> {
        if self.drawn.is_some_and(|d| (d.w, d.h) == (r.w, r.h)) {
            let wide = Self::wide(self.monitor().map_or(1.0, |m| m.scale));
            if let Some(s) = &self.stage {
                s.place(r.inset(-wide, -wide))?;
            }
        }
        Ok(())
    }
    /// In the middle of something long: do not let the window get away.
    fn keep_up(&mut self) -> Result<()> {
        wants(self.target).map_or(Ok(()), |r| self.follow(r))
    }
    /// Whether it was pulled to another monitor than the one there is a picture of.
    fn crossed(&self) -> bool {
        self.held && self.on != self.screen_of()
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
    fn wide(k: f32) -> f32 {
        (WIDE * k).round()
    }

    /// Whether the monitor the window is on now is connected to another graphics card than the one in use.
    fn elsewhere(&mut self) -> bool {
        let now = self.screen_of();
        if now == self.asked {
            return false;
        }
        let card = card_of(now);
        let other = card.is_some() && self.stage.as_ref().is_some_and(|s| s.card != card);
        if !other {
            self.asked = now;
        }
        other
    }

    /// Look at what is around the window now, and draw the frame if that has changed.
    fn look(&mut self) -> Result<()> {
        if self.stage.as_ref().is_some_and(|s| pace::lost(&s.lens.device)) {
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
            self.stage = None;
            self.stage = Some(Stage::new(self.asked)?);
        }
        let Some(m) = self.monitor() else { return Ok(()) };
        let far = Self::wide(m.scale) + (AROUND * m.scale).round();
        let (x, y) = ((r.x - far).max(m.x as f32), (r.y - far).max(m.y as f32));
        let at = rect(x, y, (r.right() + far).min((m.x + m.w) as f32) - x, (r.bottom() + far).min((m.y + m.h) as f32) - y);
        let Some(stage) = &self.stage else { return Ok(()) };
        if at.w < 1.0 || at.h < 1.0 {
            return Ok(());
        }
        let Some(mut p) = stage.behind(at) else {
            // While Windows asks for a password, for one.
            self.later();
            return Ok(());
        };
        // It moved on in the meantime; the next look is already on its way.
        if outline(self.target) != Some(r) {
            self.soon(SETTLED);
            return Ok(());
        }
        let hole = ((r.x - at.x) as i32 - 1, (r.y - at.y) as i32 - 1, (r.right() - at.x) as i32 + 1, (r.bottom() - at.y) as i32 + 1);
        let now = print(&p, hole);
        if self.was != Some(now) || self.drawn != Some(r) {
            mirror(&mut p, hole, far as i32);
            let wait = self.suit(&p, hole);
            if let Some(s) = &self.stage {
                let t = s.lens.upload(p.w, p.h, &p.bgra)?;
                if let Some((c, c_at)) = &self.canvas {
                    // Just let go: what is below the window is known.
                    copy(&s.lens.context, (c, *c_at), (&t, at), r);
                }
                self.behind(&t, at, m.scale)?;
            }
            if self.patience.is_none() {
                self.canvas = None;
            }
            self.was = Some(now);
            self.draw(r)?;
            if let Some(t) = wait {
                // It should turn, but not yet.
                self.was = None;
                self.soon(t);
                return Ok(());
            }
        }
        if let Some(s) = self.stage.as_ref().filter(|s| !s.shown() && self.drawn == Some(r)) {
            s.above(hwnd(self.target));
        }
        // Over the desktop alone nothing changes by itself. Elsewhere it looks less and less often, also where something always
        // changes: a picture of the screen holds everything up for a moment.
        if std::mem::take(&mut self.more) || !below(self.target, r.inset(-far, -far)).is_empty() {
            self.later();
        }
        // Now there is time for it. When the window is taken hold of there is not.
        self.desktop(&m);
        Ok(())
    }
    fn later(&mut self) {
        self.soon(self.again);
        self.again = (self.again * 2).min(SELDOM);
    }
    /// See to it that the picture of the desktop is there.
    fn desktop(&mut self, m: &util::Monitor) {
        if self.wallpaper.as_ref().is_none_or(|w| w.0 != m.id) {
            let (w, h) = ((m.w / 2).max(1) as u32, (m.h / 2).max(1) as u32);
            self.wallpaper = Some((m.id, wallpaper::pixels(&wallpaper::current(m.x + m.w / 2, m.y + m.h / 2), w, h)));
        }
    }
    /// The whole screen, for as long as the window is held. Where the window is now, the wallpaper has to do until the pictures of
    /// the windows below arrive.
    fn whole(&mut self) -> Result<()> {
        self.on = self.screen_of();
        if self.elsewhere() {
            // To change cards takes too long to do it under somebody's hand.
            if let Some(s) = &self.stage {
                s.hide();
            }
            self.forget();
            self.away = true;
            return Ok(());
        }
        let (Some(r), Some(m)) = (outline(self.target), self.monitor()) else { return Ok(()) };
        let at = rect(m.x as f32, m.y as f32, m.w as f32, m.h as f32);
        let Some(mut p) = self.stage.as_ref().and_then(|s| s.behind(at)) else { return Ok(()) };
        // It may have moved while the picture was taken, and must not be seen in it itself.
        let r = outline(self.target).map_or(r, |now| both(r, now));
        self.keep_up()?;
        self.desktop(&m);
        let hole = ((r.x - at.x) as i32 - 1, (r.y - at.y) as i32 - 1, (r.right() - at.x) as i32 + 1, (r.bottom() - at.y) as i32 + 1);
        if let Some((_, wall)) = &self.wallpaper {
            for y in hole.1.max(0)..hole.3.min(m.h) {
                for x in hole.0.max(0)..hole.2.min(m.w) {
                    let from = (((y as u32 / 2).min(wall.h - 1) * wall.w + (x as u32 / 2).min(wall.w - 1)) * 4) as usize;
                    p.bgra[((y * m.w + x) * 4) as usize..][..4].copy_from_slice(&wall.bgra[from..from + 4]);
                }
            }
        }
        if self.dark.is_none() {
            let _ = self.suit(&p, hole);
        }
        self.keep_up()?;
        self.stills.clear();
        self.canvas = None;
        if let Some(s) = &self.stage {
            let t = s.lens.upload(p.w, p.h, &p.bgra)?;
            self.canvas = Some((t, at));
        }
        self.sent = Some(Instant::now());
        let there = below(self.target, r);
        for (h, at) in &there {
            // One that cannot be taken leaves the desktop to be seen in its place.
            if let Some(Ok(x)) = self.stage.as_ref().map(|s| Still::ask(&s.lens.device, *h, *at)) {
                self.stills.push(x);
            }
            self.keep_up()?;
        }
        self.tally.below = (there.len(), self.stills.len(), 0);
        self.gap = r.inset(-1.0, -1.0);
        self.patience = (!self.stills.is_empty()).then(|| Instant::now() + PATIENCE);
        self.was = None;
        self.scenery()?;
        // It has moved since.
        match wants(self.target) {
            Some(r) => self.draw(r),
            None => Ok(()),
        }
    }
    /// Put the pictures of the windows below in, all at once, from the bottom.
    fn arrived(&mut self) -> Result<()> {
        let Some(end) = self.patience else { return Ok(()) };
        let missing = self.stills.iter_mut().filter_map(|s| (!s.came()).then_some(())).count();
        if missing > 0 && Instant::now() < end {
            return Ok(());
        }
        self.patience = None;
        let stills = std::mem::take(&mut self.stills);
        self.tally.below.2 = stills.len() - missing;
        self.tally.came = self.sent.map_or(0, |t| t.elapsed().as_millis());
        let corner = CORNER * self.monitor().map_or(1.0, |m| m.scale);
        if let (Some(s), Some((c, at))) = (&self.stage, &self.canvas) {
            for x in stills.iter().rev() {
                if let Some((_, t)) = &x.got {
                    for part in solid(x.at, corner).into_iter().filter_map(|q| common(q, self.gap)) {
                        copy(&s.lens.context, (t, x.at), (c, *at), part);
                    }
                }
            }
        }
        drop(stills);
        if self.held {
            self.scenery()?;
            self.redraw = Some(Instant::now());
        } else {
            // Let go already: draw again with what is known now.
            self.was = None;
            self.soon(Duration::ZERO);
        }
        Ok(())
    }
    /// What the glass shows while the window is held.
    fn scenery(&mut self) -> Result<()> {
        let Some((t, at)) = self.canvas.clone() else { return Ok(()) };
        let k = self.monitor().map_or(1.0, |m| m.scale);
        self.behind(&t, at, k)
    }
    /// Light or dark glass, whichever goes with what is around. It does not go to and fro: then this says how long to wait.
    fn suit(&mut self, p: &Pixels, hole: (i32, i32, i32, i32)) -> Option<Duration> {
        let style = *self.style.lock().unwrap_or_else(|e| e.into_inner());
        let new = if style.adapt { Palette::suits_dark(brightness(p, hole), style.dark, self.dark.unwrap_or(style.dark)) } else { style.dark };
        if self.dark == Some(new) {
            return None;
        }
        // Somebody who changes the settings wants to see it at once.
        if let Some(t) = self.turned.filter(|t| style.adapt && t.elapsed() < STAY) {
            return Some(STAY - t.elapsed().min(STAY));
        }
        // Nobody sees the first one turn.
        self.turned = self.drawn.and(self.dark).map(|_| Instant::now());
        self.dark = Some(new);
        None
    }
    /// Blur the picture that shows what is at `at`.
    fn behind(&mut self, t: &ID3D11Texture2D, at: Rect, k: f32) -> Result<()> {
        let blur = self.style.lock().unwrap_or_else(|e| e.into_inner()).blur;
        let Some(s) = &self.stage else { return Ok(()) };
        s.lens.prepare(&mut self.scene, t, at, blur * k)
    }
    /// Draw the frame around `r`, or see to it that this is done as soon as the card has time.
    fn draw(&mut self, r: Rect) -> Result<()> {
        if self.away {
            return Ok(());
        }
        let k = self.monitor().map_or(1.0, |m| m.scale);
        let style = *self.style.lock().unwrap_or_else(|e| e.into_inner());
        let (Some(stage), Some(scene)) = (&mut self.stage, &self.scene) else { return Ok(()) };
        let now = Instant::now();
        if let Some(t) = stage.pace.wait(now) {
            self.redraw = Some(now + t);
            self.tally.step = self.tally.step.max(stage.pace.rhythm.step().as_millis());
            // One picture that took long says little: something else may just have begun.
            let (since, drawn) = *self.busy.get_or_insert((now, self.tally.drawn));
            if stage.pace.rhythm.step() <= SLOW {
                self.busy = None;
            } else if self.held && now - since > ENOUGH && self.tally.drawn >= drawn + 2 {
                say("the graphics card is busy: no frame until the window is let go");
                stage.hide();
                (self.away, self.redraw, self.drawn) = (true, None, None);
            }
            return Ok(());
        }
        self.redraw = None;
        let wide = Self::wide(k);
        let outer = r.inset(-wide, -wide);
        // One point over the window's own thin border.
        let pane = Pane { glass: outer, radius: CORNER * k + wide, hole: Some((r.inset(1.0, 1.0), CORNER * k - 1.0)), scale: k, over: 0.0 };
        let dark = self.dark.unwrap_or(style.dark);
        let part = self.turned.map_or(1.0, |t| (now - t).as_secs_f32() / SHIFT.as_secs_f32());
        let new = &style.pals[dark as usize];
        if part < 1.0 {
            stage.draw(outer, &pane, scene, &[(&style.pals[!dark as usize], 1.0), (new, part * part * (3.0 - 2.0 * part))])?;
            // There is another step to come.
            self.redraw = Some(now);
        } else {
            stage.draw(outer, &pane, scene, &[(new, 1.0)])?;
        }
        stage.above(hwnd(self.target));
        self.drawn = Some(r);
        self.tally.drawn += 1;
        self.failed = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: u32, h: u32) -> Pixels {
        Pixels { w, h, bgra: (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, 0, 255]).collect() }
    }
    fn at(p: &Pixels, x: u32, y: u32) -> (u8, u8) {
        let i = ((y * p.w + x) * 4) as usize;
        (p.bgra[i], p.bgra[i + 1])
    }
    #[test]
    fn the_surroundings_are_mirrored_into_the_window() {
        let mut p = numbered(100, 80);
        mirror(&mut p, (20, 20, 80, 60), 10);
        assert_eq!(at(&p, 20, 40), (19, 40), "beside the left edge");
        assert_eq!(at(&p, 25, 40), (14, 40));
        assert_eq!(at(&p, 79, 40), (80, 40));
        assert_eq!(at(&p, 50, 22), (50, 17));
        assert_eq!(at(&p, 50, 59), (50, 60));
        assert_eq!(at(&p, 50, 40), (50, 40), "the middle is left alone");
        assert_eq!(at(&p, 10, 10), (10, 10));
    }
    #[test]
    fn nothing_is_taken_from_beyond_the_screen() {
        // At the left and upper edge of the screen.
        let mut p = numbered(100, 80);
        mirror(&mut p, (-1, -1, 60, 50), 30);
        assert_eq!(at(&p, 59, 5), (60, 5));
        assert_eq!(at(&p, 5, 49), (5, 50));
        let whole = numbered(40, 40);
        let mut p = whole.clone();
        mirror(&mut p, (-1, -1, 41, 41), 30);
        assert!(p == whole);
    }
    #[test]
    fn only_what_is_around_the_window_counts_as_a_change() {
        let hole = (20, 20, 80, 60);
        let a = numbered(100, 80);
        let mut b = a.clone();
        b.bgra[(40 * 100 + 50) * 4] ^= 1;
        assert_eq!(print(&a, hole), print(&b, hole));
        b.bgra[(40 * 100 + 5) * 4] ^= 1;
        assert_ne!(print(&a, hole), print(&b, hole));
    }
    #[test]
    fn only_what_both_show_is_copied() {
        // A window that hangs over the left edge of the screen, and whose picture is a little smaller than its place.
        let (b, r) = cut(rect(-50.0, 100.0, 300.0, 200.0), rect(0.0, 0.0, 120.0, 400.0), (300, 190)).unwrap();
        assert_eq!((b.left, b.top, b.right, b.bottom), (50, 0, 170, 190));
        assert_eq!(r, rect(0.0, 100.0, 120.0, 190.0));
        assert!(cut(rect(0.0, 0.0, 10.0, 10.0), rect(20.0, 0.0, 5.0, 5.0), (10, 10)).is_none());
    }
    #[test]
    fn the_windows_below_are_put_in_their_place() {
        let lens = Lens::new(smooth_compose::lens::device().unwrap()).unwrap();
        let flat = |w: u32, h: u32, c: u8| lens.upload(w, h, &[c, c, c, 255].repeat((w * h) as usize)).unwrap();
        // The screen with the desktop where the window was, a large window below and a small one on that.
        let (screen, screen_at) = (flat(100, 80, 10), rect(-100.0, 0.0, 100.0, 80.0));
        let gap = rect(-80.0, 20.0, 50.0, 40.0);
        for (c, at) in [(20, rect(-120.0, 10.0, 60.0, 60.0)), (30, rect(-70.0, 30.0, 20.0, 10.0))] {
            copy(&lens.context, (&flat(at.w as u32, at.h as u32, c), at), (&screen, screen_at), gap);
        }
        let shown = lens.canvas(100, 80).unwrap();
        unsafe { lens.context.CopyResource(&shown, &screen) };
        let px = lens.read(&shown).unwrap();
        let at = |x: i32, y: i32| px[((y * 100 + x + 100) * 4) as usize];
        assert_eq!((at(-75, 25), at(-65, 35), at(-40, 25)), (20, 30, 10));
        assert_eq!(at(-90, 25), 10, "outside the gap the screen is right already");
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
    fn a_window_leaves_out_its_round_corners() {
        let r = rect(10.0, 20.0, 100.0, 60.0);
        let parts = solid(r, 7.5);
        for (x, y, n) in [(11.0, 21.0, 0), (109.0, 79.0, 0), (60.0, 20.5, 1), (10.5, 50.0, 1), (109.5, 50.0, 1), (60.0, 50.0, 1)] {
            assert_eq!(parts.iter().filter(|q| x > q.x && x < q.right() && y > q.y && y < q.bottom()).count(), n, "{x} {y}");
        }
        assert_eq!(both(r, rect(0.0, 30.0, 50.0, 80.0)), rect(0.0, 20.0, 110.0, 90.0));
    }
}
