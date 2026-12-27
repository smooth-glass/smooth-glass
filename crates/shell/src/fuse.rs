//! A fuse. `pace` keeps every picture of ours small, but it only knows our own work on the card. What the window manager does on our
//! account it cannot see, and that is what everybody feels: when the desktop is put together ten times a second instead of a
//! hundred, the pointer crawls with it. So while something of ours moves, the desktop is timed for a moment every second. If it
//! crawls for three seconds in a row, less of our glass moves from then on, and a copy on trial (`--try`) ends altogether.
//!
//! Nothing runs while nothing moves.
use crate::diag::Load;
use crate::jobs::{Link, Msg};
use crate::pace::note;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::OnceLock;
use std::thread::Thread;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

/// How often to look, and how long after the last thing has moved.
const EVERY: Duration = Duration::from_secs(1);
const STAYS: Duration = Duration::from_secs(5);
/// So many pictures of the desktop are timed, but not for longer than that, and if not even one comes it hangs.
const PICTURES: u32 = 8;
const LONG: Duration = Duration::from_millis(800);
const HANGS: Duration = Duration::from_secs(3);
/// Fewer pictures a second than this are a crawl, on a screen of any kind. So is a quarter of what there was before, if it is few.
const CRAWL: f32 = 20.0;
/// Not the 24 a second that some screens go down to for a film.
const FEW: f32 = 23.5;
const MOST: f32 = 1000.0;
/// In percent of the busiest card, for us and the window manager together.
const FULL: f64 = 90.0;
/// How many times in a row.
const TIMES: u32 = 3;
/// The card alone says little where the desktop keeps up all the same: one that has slowed down to save power is soon full.
const OFTEN: u32 = 8;
/// If the interface has not ended by then it never will.
const PATIENCE: Duration = Duration::from_secs(4);

static TRIAL: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicBool = AtomicBool::new(false);
static ASLEEP: AtomicBool = AtomicBool::new(false);
static BLOWN: AtomicBool = AtomicBool::new(false);
/// The interface has ended, and what is left has something to say to the user.
static LEFT: AtomicBool = AtomicBool::new(false);
/// Nobody sees the desktop. Then nobody knows either how long it takes to put it together.
static DARK: AtomicBool = AtomicBool::new(false);
/// There are other screens now, which may be slower.
static OTHER: AtomicBool = AtomicBool::new(false);
/// When something has moved last, in milliseconds since the start.
static STIRRED: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();
static THREAD: OnceLock<Thread> = OnceLock::new();

/// Whether this copy is only being tried out. Then `glass.log` says more.
pub fn trial() -> bool {
    TRIAL.load(Relaxed)
}
/// Whether it has ended because of this.
pub fn blown() -> bool {
    BLOWN.load(Relaxed)
}
/// The interface has ended by itself.
pub fn left() {
    LEFT.store(true, Release);
}
/// The screens are on and nobody has locked them.
pub fn visible(on: bool) {
    DARK.store(!on, Relaxed);
    OTHER.store(true, Relaxed);
    if on {
        stir();
    }
}
pub fn other_screens() {
    OTHER.store(true, Relaxed);
}
/// Something moves in or behind our glass.
pub fn stir() {
    let Some(start) = START.get() else { return };
    STIRRED.store(start.elapsed().as_millis() as u64, Release);
    if ASLEEP.swap(false, AcqRel) {
        THREAD.get().inspect(|t| t.unpark());
    }
}
/// There is a panel. A copy on trial is watched for as long as there is one.
pub fn open(on: bool) {
    if OPEN.swap(on, Relaxed) != on && on {
        stir();
    }
}
pub fn start(link: &Link, on_trial: bool) {
    TRIAL.store(on_trial, Relaxed);
    let link = link.clone();
    let end = || unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    };
    watch(on_trial, desktop, move |ours| link.send(Msg::Strained(ours)), end);
}
/// `desktop`: how many pictures a second it gets to. `tell` the interface that it is too much, and `end` it if it does not listen.
fn watch(on_trial: bool, desktop: fn() -> Option<f32>, tell: impl Fn(bool) + Send + 'static, end: fn()) {
    smooth_platform::util::thread("fuse", move || {
        let start = *START.get_or_init(Instant::now);
        let _ = THREAD.set(std::thread::current());
        // Somebody else waits for the desktop, as nobody knows whether it ever answers.
        let (ask, asked) = channel::<()>();
        let (answer, told) = channel();
        smooth_platform::util::thread("desktop", move || while asked.recv().is_ok() && answer.send(desktop()).is_ok() {});
        let stirred = || start.elapsed().saturating_sub(Duration::from_millis(STIRRED.load(Acquire))) < STAYS;
        let moves = || !DARK.load(Relaxed) && (stirred() || on_trial && OPEN.load(Relaxed));
        let mut load: Option<Load> = None;
        let mut strain = Strain::default();
        // It has been asked, and has not said anything yet.
        let mut asking = false;
        loop {
            if OTHER.swap(false, Relaxed) {
                strain = Strain::default();
            }
            if !moves() {
                (strain, load) = (Strain { best: strain.best, ..Default::default() }, None);
                ASLEEP.store(true, Release);
                if !moves() {
                    std::thread::park();
                }
                ASLEEP.store(false, Release);
                continue;
            }
            let t = Instant::now();
            // One that comes too late has been counted already, as none at all.
            asking = asking && told.try_recv().is_err();
            if !asking && ask.send(()).is_err() {
                return;
            }
            let late = std::mem::replace(&mut asking, true);
            let pictures = match told.recv_timeout(HANGS) {
                Ok(n) => {
                    asking = false;
                    if late {
                        continue;
                    }
                    n
                }
                Err(RecvTimeoutError::Timeout) => Some(0.0),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if DARK.load(Relaxed) {
                continue;
            }
            // Where nothing has moved for a while there may be no next one to wait for.
            let pictures = pictures.filter(|n| *n > 0.0 || stirred());
            // Of the time since it was asked last. That is not quite free, so elsewhere only once there is a reason.
            let busy = load.as_mut().map(|l| l.read());
            if load.is_none() && on_trial {
                load = Load::new();
            }
            let why = strain.see(pictures, busy.filter(|_| on_trial).map(|b| b.0));
            // It has just begun, so that there is something to compare with the next time.
            if load.is_none() && strain.slow > 0 {
                load = Load::new();
            }
            if let Some(why) = why {
                // Where others keep the card busy, a game for one, it is not for us to give up everything.
                let ours = busy.is_none_or(|b| b.1 < 50.0);
                let others = if ours { "" } else { ", with other programs busy on the card" };
                note("glass.log", &format!("{why}{others}: {}", if on_trial { "this trial ends" } else { "less of the glass moves from now on" }));
                BLOWN.store(on_trial, Relaxed);
                tell(ours);
                if on_trial {
                    std::thread::sleep(PATIENCE);
                    if LEFT.load(Acquire) {
                        return;
                    }
                    note("glass.log", "the interface did not end by itself");
                    return end();
                }
                strain = Strain { best: strain.best, ..Default::default() };
                load = None;
                // See whether that helped.
                stir();
            }
            std::thread::sleep(EVERY.saturating_sub(t.elapsed()));
        }
    });
}
/// How many times a second the desktop is put together just now. `None`: Windows does not tell.
fn desktop() -> Option<f32> {
    let next = || unsafe { DwmFlush() }.is_ok();
    // The one that is under way.
    let since = Instant::now();
    if !next() {
        return None;
    }
    let first = since.elapsed();
    let (since, mut n) = (Instant::now(), 0);
    while n < PICTURES && first + since.elapsed() < LONG {
        if !next() {
            return None;
        }
        n += 1;
    }
    let rate = if n == 0 { 1.0 / first.as_secs_f32().max(0.001) } else { n as f32 / since.elapsed().as_secs_f32().max(0.001) };
    // Faster than any screen: it did not wait at all, so this says nothing.
    Some(rate).filter(|r| *r < MOST)
}

/// What has been seen lately.
#[derive(Default)]
struct Strain {
    /// The most pictures a second so far.
    best: f32,
    slow: u32,
    full: u32,
}
impl Strain {
    /// `pictures`: of the desktop, a second. `busy`: the card with us and the desktop, in percent. Returns why it has been enough.
    fn see(&mut self, pictures: Option<f32>, busy: Option<f64>) -> Option<String> {
        let n = pictures.unwrap_or(f32::INFINITY);
        self.best = self.best.max(pictures.unwrap_or(0.0));
        // Where not even one came, that look has taken long enough to count twice.
        let looks = if n == 0.0 { 2 } else { 1 };
        self.slow = if n < CRAWL || n < FEW && n < self.best / 4.0 { self.slow + looks } else { 0 };
        self.full = if busy.is_some_and(|b| b >= FULL) { self.full + 1 } else { 0 };
        if self.slow >= TIMES {
            return Some(format!("the desktop came down to {n:.0} pictures a second, from {:.0}", self.best));
        }
        let behind = n < self.best * 0.75;
        (self.full >= if behind { TIMES } else { OFTEN }).then(|| format!("the graphics card was {:.0} % busy with the glass", busy.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_takes_a_while_to_blow() {
        let mut s = Strain::default();
        assert!(s.see(Some(144.0), Some(35.0)).is_none());
        // A moment now and then is nothing: a program starts, a screen comes.
        for _ in 0..5 {
            assert!(s.see(Some(8.0), Some(99.0)).is_none() && s.see(Some(6.0), Some(99.0)).is_none());
            assert!(s.see(Some(120.0), Some(40.0)).is_none());
        }
        assert!(s.see(Some(8.0), None).is_none() && s.see(Some(9.0), None).is_none());
        assert_eq!(s.see(Some(7.0), None).unwrap(), "the desktop came down to 7 pictures a second, from 144");
        // Only the card.
        let mut s = Strain::default();
        assert!((0..OFTEN - 1).all(|_| s.see(Some(60.0), Some(95.0)).is_none()) && s.see(Some(60.0), Some(50.0)).is_none());
        assert!((0..OFTEN - 1).all(|_| s.see(Some(60.0), Some(96.0)).is_none()));
        assert_eq!(s.see(Some(60.0), Some(97.0)).unwrap(), "the graphics card was 97 % busy with the glass");
        // And the desktop falls behind, if not by much.
        assert!(s.see(Some(144.0), Some(20.0)).is_none() || s.full == 0);
        s.full = 0;
        assert!((0..TIMES - 1).all(|_| s.see(Some(90.0), Some(95.0)).is_none()) && s.see(Some(90.0), Some(95.0)).is_some());
        // It hangs. Once is not enough: it may have been the last one for now.
        let mut s = Strain::default();
        assert!(s.see(Some(0.0), None).is_none() && s.see(None, None).is_none());
        assert!(s.see(Some(0.0), None).is_none() && s.see(Some(0.0), None).is_some());
    }
    /// All of it, with a desktop that comes to a crawl.
    #[test]
    fn a_trial_ends_when_the_desktop_crawls_and_nobody_looks_before() {
        static LOOKS: AtomicU64 = AtomicU64::new(0);
        static SLOW: AtomicBool = AtomicBool::new(false);
        static ENDED: AtomicBool = AtomicBool::new(false);
        static LATE: AtomicBool = AtomicBool::new(false);
        let desktop = || {
            LOOKS.fetch_add(1, Relaxed);
            if LATE.swap(false, Relaxed) {
                std::thread::sleep(HANGS + Duration::from_millis(300));
                return Some(6.0);
            }
            Some(if SLOW.load(Relaxed) { 6.0 } else { 144.0 })
        };
        let (tell, told) = channel();
        // As if nothing had moved for a while.
        START.get_or_init(|| Instant::now().checked_sub(Duration::from_secs(60)).unwrap());
        watch(true, desktop, move |ours| tell.send(ours).unwrap_or_default(), || ENDED.store(true, Relaxed));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(LOOKS.load(Relaxed), 0, "nothing moves");
        stir();
        assert!(told.recv_timeout(Duration::from_millis(1500)).is_err());
        assert!((1..4).contains(&LOOKS.load(Relaxed)), "{LOOKS:?}");
        // One answer that comes too late is one moment of trouble, not two.
        LATE.store(true, Relaxed);
        stir();
        assert!(told.recv_timeout(HANGS + Duration::from_millis(1800)).is_err());
        assert!(!LATE.load(Relaxed));
        // Nobody looks while the screens are off.
        visible(false);
        std::thread::sleep(Duration::from_millis(1200));
        let looks = LOOKS.load(Relaxed);
        stir();
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(LOOKS.load(Relaxed), looks);
        visible(true);
        SLOW.store(true, Relaxed);
        let since = Instant::now();
        assert_eq!(told.recv_timeout(Duration::from_secs(5)), Ok(true));
        assert!(since.elapsed() < Duration::from_secs(4) && blown());
        assert!(!ENDED.load(Relaxed), "the interface has a moment to leave by itself");
        std::thread::sleep(PATIENCE + Duration::from_millis(500));
        assert!(ENDED.load(Relaxed), "and then it is ended");
    }
    #[test]
    fn no_answer_is_no_reason_to_blow() {
        let mut s = Strain::default();
        assert!((0..9).all(|_| s.see(None, None).is_none()));
        assert!((0..9).all(|_| s.see(Some(60.0), None).is_none()));
        assert_eq!(s.best, 60.0);
    }
    #[test]
    fn slow_screens_are_no_crawl() {
        let mut s = Strain::default();
        // 24 and 30 pictures a second are all that some of them have, and some say nothing.
        assert!((0..9).all(|i| s.see([Some(24.0), Some(30.0), None][i % 3], None).is_none()));
        // From a fast one that is another matter.
        let mut s = Strain::default();
        s.see(Some(144.0), None);
        assert!((0..9).all(|_| s.see(Some(23.976), None).is_none()), "it shows a film");
        assert!((0..2).all(|_| s.see(Some(22.0), None).is_none()));
        assert!(s.see(Some(22.0), None).is_some());
    }
}
