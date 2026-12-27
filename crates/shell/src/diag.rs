//! What all this costs: the graphics cards, the processor and memory, for us, for the desktop and for everything else, and how long the
//! card takes over each part of the glass. Off unless the user switches it on (`general.diagnose`); then `diagnostics.log` gets a few
//! lines every ten seconds. `--measure` does the same once, with a window of its own that moves in always the same way, so that
//! two programs can be compared. Neither writes the title of a window or the name of another program.
use crate::pace::note;
use smooth_platform::util;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static ON: AtomicBool = AtomicBool::new(false);
/// Goes up whenever it is switched, so that the thread of before knows that it is over.
static TURN: AtomicU32 = AtomicU32::new(0);
/// What the card took for each part of the glass: how often, and in seconds altogether.
static PARTS: Mutex<BTreeMap<&'static str, (u32, f32)>> = Mutex::new(BTreeMap::new());

pub fn on() -> bool {
    ON.load(Relaxed)
}
pub fn add(part: &'static str, seconds: f32) {
    if on() {
        let mut p = PARTS.lock().unwrap_or_else(|e| e.into_inner());
        let v = p.entry(part).or_default();
        *v = (v.0 + 1, v.1 + seconds);
    }
}
pub fn set(want: bool) {
    if ON.swap(want, Relaxed) == want {
        return;
    }
    let turn = TURN.fetch_add(1, Relaxed) + 1;
    if !want {
        return;
    }
    util::thread("diagnose", move || {
        let file = "diagnostics.log";
        let mut g = match Gauge::new() {
            Ok(g) => g,
            Err(e) => return note(file, &format!("Windows does not tell: {e}")),
        };
        note(file, &format!("on, {} {}", smooth_core::APP, env!("CARGO_PKG_VERSION")));
        let mut since = Instant::now();
        loop {
            // In short steps, so that switching it off and on again does not leave two of them.
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(500));
                if TURN.load(Relaxed) != turn {
                    return note(file, "off");
                }
            }
            let own = std::process::id();
            for l in g.read().lines(|pid, _| pid == own) {
                note(file, &l);
            }
            let t = since.elapsed().as_secs_f32();
            since = Instant::now();
            for (part, (n, s)) in std::mem::take(&mut *PARTS.lock().unwrap_or_else(|e| e.into_inner())) {
                note(file, &format!("  {part}: {:.0} a second, {:.2} ms of the card each, {:.1} % of its time", n as f32 / t, s * 1000.0 / n as f32, s / t * 100.0));
            }
        }
    });
}

/// One reading: what each process did since the one before.
#[derive(Default)]
struct Reading {
    names: BTreeMap<u32, String>,
    /// Card, kind of work, process: percent.
    card: Vec<(String, String, u32, f64)>,
    /// Bytes, on the card and borrowed from the computer.
    card_memory: Vec<(u32, f64)>,
    /// By name of the program: percent of all processors, and bytes.
    cpu: Vec<(String, f64)>,
    memory: Vec<(String, f64)>,
}
impl Reading {
    /// `ours`: whether a process is one of those it is about.
    fn lines(&self, ours: impl Fn(u32, &str) -> bool) -> Vec<String> {
        let group = |pid: u32| match self.names.get(&pid).map_or("", |n| n.as_str()) {
            n if ours(pid, n) => 0,
            "dwm.exe" => 1,
            _ => 2,
        };
        let mut cards: BTreeMap<(&str, &str), [f64; 3]> = BTreeMap::new();
        for (card, work, pid, v) in &self.card {
            cards.entry((card, work)).or_default()[group(*pid)] += v;
        }
        let used = |v: &[f64; 3]| v.iter().sum::<f64>() >= 0.5;
        let mut out: Vec<_> = cards.iter().filter(|c| used(c.1)).map(|((c, w), v)| format!("{c}, {w}: Smooth Glass {:.1} %, desktop {:.1} %, others {:.1} %", v[0], v[1], v[2])).collect();
        if self.card.is_empty() {
            out.push("cards: Windows does not tell".into());
        }
        if self.cpu.is_empty() {
            out.push("processor: Windows does not tell".into());
            return out;
        }
        // Here Windows goes by the name of the program, without the ending.
        let own: Vec<String> = self.names.iter().filter(|(p, n)| ours(**p, n)).map(|(_, n)| n.trim_end_matches(".exe").to_string()).collect();
        let sum = |all: &[(String, f64)], f: &dyn Fn(&str) -> bool| all.iter().filter(|v| f(v.0.split('#').next().unwrap_or("").to_lowercase().as_str())).map(|v| v.1).sum::<f64>();
        let smooth = |n: &str| own.iter().any(|o| o == n);
        out.push(format!(
            "processor: Smooth Glass {:.1} %, desktop {:.1} %, others {:.1} %",
            sum(&self.cpu, &smooth),
            sum(&self.cpu, &|n| n == "dwm"),
            sum(&self.cpu, &|n| !smooth(n) && !matches!(n, "dwm" | "idle" | "_total"))
        ));
        let card: f64 = self.card_memory.iter().filter(|m| group(m.0) == 0).map(|m| m.1).sum();
        out.push(format!("memory of Smooth Glass: {:.0} MB, and {:.0} MB for the cards", sum(&self.memory, &smooth) / 1048576.0, card / 1048576.0));
        out
    }
}

/// Windows' own counters, the ones the Task Manager shows.
struct Gauge {
    query: PDH_HQUERY,
    card: PDH_HCOUNTER,
    card_memory: [PDH_HCOUNTER; 2],
    cpu: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    /// The number Windows has for each card, as it is written in the names of the counters.
    cards: Vec<(String, String)>,
}
impl Drop for Gauge {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}
/// How busy the cards are.
pub struct Load(Gauge);
impl Load {
    pub fn new() -> Option<Load> {
        Gauge::of(false).ok().map(Load)
    }
    /// The one that has most to do for us and the desktop since the last time, in percent: with that, and with everybody else.
    pub fn read(&mut self) -> (f64, f64) {
        let r = self.0.read();
        busiest(&r, std::process::id())
    }
}
fn busiest(r: &Reading, own: u32) -> (f64, f64) {
    let mut cards: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    for (card, _, pid, v) in r.card.iter().filter(|c| c.1 == "3d") {
        let c = cards.entry(card).or_default();
        if *pid == own || r.names.get(pid).is_some_and(|n| n == "dwm.exe") {
            c.0 += v;
        } else {
            c.1 += v;
        }
    }
    cards.into_values().max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))).unwrap_or_default()
}
impl Gauge {
    fn new() -> Result<Gauge> {
        Gauge::of(true)
    }
    /// `all`: not only how busy the cards are. The rest costs more to ask for.
    fn of(all: bool) -> Result<Gauge> {
        let fine = |r: u32| if r == 0 { Ok(()) } else { Err(Error::from_hresult(HRESULT(r as i32))) };
        unsafe {
            let mut query = PDH_HQUERY::default();
            fine(PdhOpenQueryW(None, 0, &mut query))?;
            let mut g = Gauge { query, card: Default::default(), card_memory: Default::default(), cpu: Default::default(), memory: Default::default(), cards: vec![] };
            // Where one of them is not there, nothing can be read from it, and the notes say so.
            PdhAddEnglishCounterW(query, w!(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut g.card);
            if all {
                PdhAddEnglishCounterW(query, w!(r"\Process(*)\% Processor Time"), 0, &mut g.cpu);
                PdhAddEnglishCounterW(query, w!(r"\Process(*)\Working Set - Private"), 0, &mut g.memory);
                PdhAddEnglishCounterW(query, w!(r"\GPU Process Memory(*)\Dedicated Usage"), 0, &mut g.card_memory[0]);
                PdhAddEnglishCounterW(query, w!(r"\GPU Process Memory(*)\Shared Usage"), 0, &mut g.card_memory[1]);
            }
            PdhCollectQueryData(query);
            if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
                g.cards = (0..).map_while(|n| f.EnumAdapters1(n).ok()?.GetDesc1().ok()).map(|d| (luid(d.AdapterLuid), util::text(&d.Description))).collect();
            }
            Ok(g)
        }
    }
    fn read(&mut self) -> Reading {
        unsafe { PdhCollectQueryData(self.query) };
        let processors = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let mut r = Reading { names: names(), ..Default::default() };
        for (n, v) in values(self.card) {
            let Some(e) = engine(&n) else { continue };
            let card = self.cards.iter().find(|c| c.0 == e.card).map_or(e.card.as_str(), |c| c.1.as_str());
            r.card.push((card.into(), e.work, e.pid, v));
        }
        r.card_memory = self.card_memory.iter().flat_map(|c| values(*c)).filter_map(|(n, v)| Some((engine(&n)?.pid, v))).collect();
        r.cpu = values(self.cpu).into_iter().map(|(n, v)| (n, v / processors)).collect();
        r.memory = values(self.memory);
        r
    }
}
fn luid(l: LUID) -> String {
    format!("0x{:08x}_0x{:08x}", l.HighPart, l.LowPart)
}
#[derive(Debug, PartialEq)]
struct Engine {
    pid: u32,
    card: String,
    work: String,
}
/// `pid_1234_luid_0x00000000_0x0000D3F4_phys_0_eng_0_engtype_3D`; memory has no engine.
fn engine(name: &str) -> Option<Engine> {
    let name = name.to_lowercase();
    let (pid, rest) = name.strip_prefix("pid_")?.split_once("_luid_")?;
    let (card, rest) = rest.split_once("_phys_")?;
    let work = rest.split_once("engtype_").map_or("", |w| w.1);
    Some(Engine { pid: pid.parse().ok()?, card: card.into(), work: work.into() })
}
/// Without the second (`PDH_FMT_NOCAP100`), a program that keeps more than one processor busy would count as one.
const FORMAT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
fn values(c: PDH_HCOUNTER) -> Vec<(String, f64)> {
    unsafe {
        let (mut size, mut n) = (0u32, 0u32);
        if c.is_invalid() || PdhGetFormattedCounterArrayW(c, FORMAT, &mut size, &mut n, None) != PDH_MORE_DATA || size == 0 {
            return vec![];
        }
        // The names lie behind the items, in the same piece of memory.
        let mut all = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (size as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>())];
        if PdhGetFormattedCounterArrayW(c, FORMAT, &mut size, &mut n, Some(all.as_mut_ptr())) != 0 {
            return vec![];
        }
        let good = |i: &&PDH_FMT_COUNTERVALUE_ITEM_W| matches!(i.FmtValue.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA);
        all[..n as usize].iter().filter(good).filter_map(|i| Some((i.szName.to_string().ok()?, i.FmtValue.Anonymous.doubleValue))).collect()
    }
}
fn names() -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    unsafe {
        let Ok(s) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(s, &mut e).is_ok();
        while more {
            out.insert(e.th32ProcessID, util::text(&e.szExeFile).to_lowercase());
            more = Process32NextW(s, &mut e).is_ok();
        }
        let _ = CloseHandle(s);
    }
    out
}

/// `--measure name seconds [panel]`: move a window about behind the bar and write down what that costs whatever copy is running.
pub fn measure(name: &str, seconds: u32, panel: bool) {
    let file = "measure.log";
    let own = std::process::id();
    let mut g = match Gauge::new() {
        Ok(g) => g,
        Err(e) => return note(file, &format!("{name}: Windows does not tell: {e}")),
    };
    unsafe {
        let Ok(hi) = GetModuleHandleW(None) else { return };
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(paint), hInstance: hi.into(), lpszClassName: w!("SmoothGlassMeasure"), ..Default::default() });
        // On the screen with the pointer, for that is where a panel opens.
        let (x, y) = util::cursor();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY), &mut info);
        let r = info.rcMonitor;
        let (sw, sh) = (r.right - r.left, r.bottom - r.top);
        let (w, h) = (sw / 2, sh * 2 / 3);
        let Ok(win) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("SmoothGlassMeasure"), w!("Smooth Glass"), WS_OVERLAPPEDWINDOW, r.left + sw / 4, r.bottom - h, w, h, None, None, Some(hi.into()), None)
        else {
            return;
        };
        let _ = ShowWindow(win, SW_SHOW);
        let _ = SetForegroundWindow(win);
        let (start, warm) = (Instant::now(), 5.0);
        let mut asked = !panel;
        let mut counting = false;
        let mut n = 0u32;
        while start.elapsed().as_secs_f32() < warm + seconds as f32 {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            let t = start.elapsed().as_secs_f32();
            if !asked && t > 1.0 {
                // The same request as starting it a second time: it opens its settings.
                asked = true;
                crate::win::call(crate::win::Call::Show);
            }
            if !counting && t > warm {
                // From here on it counts.
                PdhCollectQueryData(g.query);
                counting = true;
            }
            // Half of the time it goes from side to side, half of the time only what is in it moves.
            if ((t / 2.5) as u32).is_multiple_of(2) {
                let x = sw as f32 / 4.0 * (1.0 + 0.8 * (t * 2.5).sin());
                let _ = SetWindowPos(win, None, r.left + x as i32, r.bottom - h, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = InvalidateRect(Some(win), None, false);
            let _ = UpdateWindow(win);
            n += 1;
            std::thread::sleep(Duration::from_millis(16));
        }
        let all = g.read();
        note(file, &format!("{name}: {seconds} s on {sw}x{sh}, the window drew {:.0} pictures a second", n as f32 / start.elapsed().as_secs_f32()));
        for l in all.lines(|pid, n| pid != own && n.starts_with("smooth")) {
            note(file, &format!("  {l}"));
        }
        let _ = DestroyWindow(win);
    }
}
unsafe extern "system" fn paint(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    static STEP: AtomicU32 = AtomicU32::new(0);
    unsafe {
        match m {
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut p);
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                let step = STEP.fetch_add(1, Relaxed) as i32;
                // Broad stripes that wander to the right.
                let wide = 80;
                for i in -1..=r.right / wide {
                    let x = i * wide + step * 4 % (wide * 4);
                    let c = [0x3050e0, 0xe0a030, 0x40c060, 0xf0f0f0][(i + step * 4 / (wide * 4) * 4).rem_euclid(4) as usize];
                    let b = CreateSolidBrush(COLORREF(c));
                    FillRect(dc, &RECT { left: x - wide * 3, right: x - wide * 2, ..r }, b);
                    FillRect(dc, &RECT { left: x + wide, right: x + wide * 2, ..r }, b);
                    let _ = DeleteObject(b.into());
                }
                let _ = EndPaint(h, &p);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CLOSE => LRESULT(0),
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_of_counters_are_understood() {
        let e = engine("pid_1234_luid_0x00000000_0x0000D3F4_phys_0_eng_0_engtype_3D").unwrap();
        assert_eq!(e, Engine { pid: 1234, card: "0x00000000_0x0000d3f4".into(), work: "3d".into() });
        assert_eq!(luid(LUID { LowPart: 0xd3f4, HighPart: 0 }), e.card);
        assert_eq!(engine("pid_7_luid_0x00000000_0x0000D3F4_phys_0").unwrap().pid, 7);
        assert_eq!(engine("_Total"), None);
    }
    #[test]
    fn everybody_gets_their_own_share_and_nobody_is_named() {
        let card = |pid: u32, v: f64| ("Card".to_string(), "3d".to_string(), pid, v);
        let r = Reading {
            names: [(1, "smooth-glass.exe"), (2, "dwm.exe"), (3, "secret.exe")].map(|(p, n)| (p, n.to_string())).into(),
            card: vec![card(1, 2.0), card(2, 5.0), card(3, 11.0), card(3, 1.0)],
            card_memory: vec![(1, 3.0 * 1048576.0), (3, 9e9)],
            cpu: [("smooth-glass", 1.5), ("dwm", 2.0), ("secret#1", 4.0), ("Idle", 80.0), ("_Total", 100.0)].map(|(n, v)| (n.to_string(), v)).into(),
            memory: vec![("smooth-glass".into(), 50.0 * 1048576.0)],
        };
        let l = r.lines(|p, _| p == 1);
        assert_eq!(l[0], "Card, 3d: Smooth Glass 2.0 %, desktop 5.0 %, others 12.0 %");
        assert_eq!(l[1], "processor: Smooth Glass 1.5 %, desktop 2.0 %, others 4.0 %");
        assert_eq!(l[2], "memory of Smooth Glass: 50 MB, and 3 MB for the cards");
        assert!(!l.concat().contains("secret"));
        assert_eq!(busiest(&r, 1), (7.0, 12.0));
        // A game on the other card does not hide what we do on this one.
        let two = Reading { card: vec![("Other".into(), "3d".into(), 3, 95.0), card(2, 92.0)], names: r.names.clone(), ..Default::default() };
        assert_eq!(busiest(&two, 1), (92.0, 0.0));
        // Only the one with the most to do counts, and only its drawing.
        let r = Reading { card: vec![("Other".into(), "3d".into(), 3, 1.0), ("Card".into(), "videodecode".into(), 3, 70.0), card(2, 40.0)], ..r };
        assert_eq!(busiest(&r, 1), (40.0, 0.0));
        assert_eq!(busiest(&Reading::default(), 1), (0.0, 0.0));
    }
}
