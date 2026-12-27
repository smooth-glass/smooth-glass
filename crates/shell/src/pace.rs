//! Keeps our own work on the graphics card out of everybody else's way. The card is shared with the desktop, the pointer included,
//! and with whatever the user is really doing, so glass that moves has to be content with what is left over.
//!
//! Three rules, and none of them depends on the card. Our orders go last wherever Windows lets a program say so. There is never more
//! than one picture on its way. And after each picture comes a rest many times as long as the card had worked on it, longer
//! still if it did not get round to it in time: on a card that is busy or slow the glass moves in bigger steps, and nothing else does.
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;

/// Not more often than this, however fast the card is: sixty times a second.
const LEAST: Duration = Duration::from_millis(16);
/// A picture may take this long without anybody having to worry. A card that has been resting needs a moment to get going.
const PATIENCE: Duration = Duration::from_millis(50);
/// If it takes longer, they come less often, but no less than this, or the glass would seem to stand still.
const TARDY: Duration = Duration::from_millis(120);
/// Only where a picture takes half a second something is really wrong.
const STUCK: Duration = Duration::from_millis(500);
const MOST: Duration = Duration::from_millis(1000);

/// A device on the card that drives a screen. A computer may have two cards and a screen on each, and then every picture made on the
/// wrong one would have to travel to the other.
pub fn device_for(monitor: isize) -> Result<ID3D11Device> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut n = 0;
        while let Ok(a) = factory.EnumAdapters1(n) {
            n += 1;
            let mut m = 0;
            while let Ok(o) = a.EnumOutputs(m) {
                m += 1;
                if o.GetDesc().is_ok_and(|d| d.Monitor.0 as isize == monitor) {
                    let mut dev = None;
                    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
                    let made = D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut dev), None, None);
                    if let (Ok(()), Some(d)) = (made, dev) {
                        return Ok(d);
                    }
                }
            }
        }
    }
    smooth_compose::lens::device()
}
/// Whether the card is gone for this device: Windows has started its driver again because it no longer answered, or it was taken away.
pub fn lost(device: &ID3D11Device) -> bool {
    unsafe { device.GetDeviceRemovedReason().is_err() }
}

/// Where notes about how it goes are kept: beside the settings. Nothing about windows or what they
/// show is ever written.
pub fn note(file: &str, text: &str) {
    use std::io::Write;
    let path = smooth_platform::util::data_dir().join(file);
    // Never more than a few pages.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 60_000) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = smooth_platform::util::now() % 86_400;
        let _ = writeln!(f, "{:02}:{:02}:{:02} UTC  {text}", t / 3600, t / 60 % 60, t % 60);
    }
}

/// Say that a device may wait. For devices of ours that draw glass, not for the one that paints letters.
pub fn yields(device: &ID3D11Device) {
    unsafe {
        if let Ok(d) = device.cast::<IDXGIDevice>() {
            let _ = d.SetGPUThreadPriority(-7);
        }
        if let Ok(d) = device.cast::<IDXGIDevice1>() {
            let _ = d.SetMaximumFrameLatency(1);
        }
    }
}

/// What follows from how the last pictures went. Knows nothing of the card, so it can be tried out.
#[derive(Clone, Copy, Debug)]
pub struct Rhythm {
    /// How many times as long as the work the rest is.
    rest: u32,
    /// What the card has worked on one picture, evened out, in seconds.
    pub work: f32,
    /// Grows for as long as pictures are late.
    late: Duration,
    /// How far apart they are at least.
    pub least: Duration,
}
impl Rhythm {
    pub fn new(rest: u32) -> Rhythm {
        Rhythm { rest, work: 0.0, late: Duration::ZERO, least: LEAST }
    }
    pub fn step(&self) -> Duration {
        Duration::from_secs_f32(self.work * (1 + self.rest) as f32).max(self.late).clamp(self.least, MOST)
    }
    /// A picture is done. `work`: what it cost the card, where it can tell. `late`: it was not done when the next one was due.
    pub fn done(&mut self, work: Option<f32>, late: bool) {
        if let Some(w) = work.filter(|w| w.is_finite() && *w >= 0.0) {
            // Up at once, down slowly.
            self.work = if w > self.work { w } else { self.work + (w - self.work) * 0.2 };
        }
        if !late {
            self.late = if self.late > self.least { self.late / 2 } else { Duration::ZERO };
        }
    }
    /// It is still not done after such a time.
    pub fn overdue(&mut self, age: Duration) {
        self.late = (self.late * 2).max(PATIENCE).min(if age < STUCK { TARDY } else { MOST });
    }
}

struct Queries {
    /// Whether the clock of the card can be trusted, and how fast it is.
    clock: ID3D11Query,
    from: ID3D11Query,
    to: ID3D11Query,
    /// In between, for `diag`, and the parts that ended there.
    marks: Vec<ID3D11Query>,
    parts: Vec<&'static str>,
}
/// As many parts one picture can have.
const MARKS: usize = 8;
/// One for each thread that draws. `rest`: see `Rhythm`.
pub struct Pace {
    cx: ID3D11DeviceContext,
    queries: Option<Queries>,
    pub rhythm: Rhythm,
    /// When the last picture was begun, and whether the card has it still.
    begun: Option<Instant>,
    under_way: bool,
    due: Instant,
    was_late: bool,
}
impl Pace {
    pub fn new(device: &ID3D11Device, rest: u32) -> Result<Pace> {
        yields(device);
        let query = |kind: D3D11_QUERY| -> Result<ID3D11Query> {
            let mut q = None;
            unsafe { device.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(&mut q))? };
            q.ok_or_else(Error::empty)
        };
        let queries = (|| -> Result<Queries> {
            Ok(Queries {
                clock: query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
                from: query(D3D11_QUERY_TIMESTAMP)?,
                to: query(D3D11_QUERY_TIMESTAMP)?,
                marks: (0..MARKS).map(|_| query(D3D11_QUERY_TIMESTAMP)).collect::<Result<_>>()?,
                parts: vec![],
            })
        })()
        .ok();
        Ok(Pace { cx: unsafe { device.GetImmediateContext()? }, queries, rhythm: Rhythm::new(rest), begun: None, under_way: false, due: Instant::now(), was_late: false })
    }
    /// How long to wait before the next picture may be begun. `None`: go ahead.
    pub fn wait(&mut self, now: Instant) -> Option<Duration> {
        if self.due > now {
            return Some(self.due - now);
        }
        if self.under_way {
            match self.answer() {
                Some(work) => {
                    self.under_way = false;
                    self.rhythm.done(work, self.was_late);
                    self.was_late = false;
                    if let Some(t) = self.begun {
                        self.due = t + self.rhythm.step();
                    }
                }
                None => {
                    let age = self.begun.map_or(Duration::ZERO, |t| now - t);
                    if age < PATIENCE {
                        // Nothing new until it is done, and then at once.
                        return Some(Duration::from_millis(4));
                    }
                    self.was_late = true;
                    self.rhythm.overdue(age);
                    self.due = now + self.rhythm.step();
                }
            }
        }
        (self.due > now).then(|| self.due - now)
    }
    /// Just before the first order of a picture, and after the last.
    pub fn begin(&mut self) {
        let now = Instant::now();
        self.begun = Some(now);
        if let Some(q) = &mut self.queries {
            q.parts.clear();
            unsafe {
                self.cx.Begin(&q.clock);
                self.cx.End(&q.from);
            }
        }
    }
    /// What was ordered since the last mark was for this part. Costs nothing unless somebody wants to know.
    pub fn mark(&mut self, part: &'static str) {
        if let Some(q) = self.queries.as_mut().filter(|q| crate::diag::on() && q.parts.len() < MARKS) {
            unsafe { self.cx.End(&q.marks[q.parts.len()]) };
            q.parts.push(part);
        }
    }
    pub fn end(&mut self) {
        if let Some(q) = &self.queries {
            unsafe {
                self.cx.End(&q.to);
                self.cx.End(&q.clock);
                self.cx.Flush();
            }
            self.under_way = true;
        }
        self.due = self.begun.unwrap_or_else(Instant::now) + self.rhythm.step();
    }
    /// There was nothing to draw after all. Look again when a picture would be due.
    pub fn skip(&mut self) {
        self.due = Instant::now() + self.rhythm.step();
    }
    /// What the last picture cost the card, in seconds, as soon as it is done. `Some(None)` if it cannot tell.
    fn answer(&self) -> Option<Option<f32>> {
        let q = self.queries.as_ref()?;
        let ask = |q: &ID3D11Query, to: *mut std::ffi::c_void, size: usize| unsafe {
            // `S_FALSE` while it is still at it, which is no error to `Result`.
            (Interface::vtable(&self.cx).GetData)(Interface::as_raw(&self.cx), Interface::as_raw(q), to, size as u32, D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32)
        };
        let mut clock = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
        let mut times = vec![0u64; q.parts.len() + 2];
        let mut said = vec![ask(&q.clock, &mut clock as *mut _ as _, size_of_val(&clock))];
        let all = [&q.from].into_iter().chain(&q.marks[..q.parts.len()]).chain([&q.to]);
        said.extend(all.zip(&mut times).map(|(q, t)| ask(q, t as *mut u64 as _, 8)));
        if said.iter().any(|r| r.is_err()) {
            // The next order will say what is wrong.
            return Some(None);
        }
        if said.iter().any(|r| *r != windows::Win32::Foundation::S_OK) {
            return None;
        }
        if clock.Disjoint.as_bool() || clock.Frequency == 0 || !times.is_sorted() {
            return Some(None);
        }
        let seconds = |a: u64, b: u64| (b - a) as f32 / clock.Frequency as f32;
        for (part, t) in q.parts.iter().zip(times.windows(2)) {
            crate::diag::add(part, seconds(t[0], t[1]));
        }
        Some(Some(seconds(times[0], times[times.len() - 1])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_fast_card_draws_every_time_and_a_slow_one_rests() {
        let mut r = Rhythm::new(4);
        for _ in 0..10 {
            r.done(Some(0.001), false);
        }
        assert_eq!(r.step(), LEAST);
        // Never more than a fifth of its time.
        r.done(Some(0.020), false);
        assert!(r.step() >= Duration::from_millis(99));
        r.done(Some(3.0), false);
        assert_eq!(r.step(), MOST);
    }
    #[test]
    fn a_busy_card_is_left_alone_and_soon_tried_again() {
        let mut r = Rhythm::new(4);
        for _ in 0..4 {
            r.overdue(Duration::from_millis(90));
        }
        assert_eq!(r.step(), TARDY);
        r.done(Some(0.001), true);
        assert_eq!(r.step(), TARDY, "it was late, so nothing gets quicker yet");
        // A card that only had to wake up is back after a few pictures.
        for _ in 0..4 {
            r.done(Some(0.001), false);
        }
        assert_eq!(r.step(), LEAST);
        for _ in 0..8 {
            r.overdue(Duration::from_secs(2));
        }
        assert_eq!(r.step(), MOST, "this one does not answer at all");
    }
    #[test]
    fn there_is_never_more_than_one_picture_on_its_way() {
        let Ok(device) = smooth_compose::lens::device() else { return println!("not here") };
        let Ok(mut p) = Pace::new(&device, 4) else { return println!("not here") };
        assert!(p.wait(Instant::now()).is_none());
        let lens = smooth_compose::lens::Lens::new(device).unwrap();
        let to = lens.target(&lens.canvas(512, 512).unwrap()).unwrap();
        for _ in 0..5 {
            let now = Instant::now();
            p.begin();
            lens.clear(&to);
            p.end();
            assert!(p.wait(now + Duration::from_millis(1)).is_some());
            let mut tries = 0;
            while let Some(t) = p.wait(Instant::now()) {
                std::thread::sleep(t);
                tries += 1;
                assert!(tries < 200, "it never answers");
            }
        }
        println!("{:.3} ms of the card a picture, one every {:?}", p.rhythm.work * 1000.0, p.rhythm.step());
    }
}
