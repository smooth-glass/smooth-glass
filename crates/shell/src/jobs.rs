//! Work done away from the interface: files, network, pictures. Each job sends its result back.
use smooth_core::agents::Agent;
use smooth_core::color::{Color, Palette};
use smooth_core::date::{self, Date};
use smooth_core::feeds::{self, Town, Weather};
use smooth_core::i18n::tr;
use smooth_core::ics::{self, Event};
use smooth_core::removal::Remove;
use smooth_core::stash::{is_shot, Picture, StashKind};
use smooth_core::usage::{self, Plan};
use smooth_core::{optics, rect, Rect};
use smooth_platform as os;
use smooth_platform::image::Pixels;
use smooth_platform::util::{data_dir, hwnd, thread, to_local};
use smooth_platform::Post;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Everything that arrives from other threads.
pub enum Msg {
    /// The desktop has slowed to a crawl (`fuse`), as far as one can tell because of us.
    Strained(bool),
    Key(os::keys::Key),
    Track(Option<os::media::Track>),
    Players(Vec<os::media::Player>),
    Levels([f32; os::audio::BANDS]),
    Sound(os::audio::Sound),
    Net(os::net::Net),
    Screens(Vec<os::power::Screen>),
    Schemes((Option<os::power::Mode>, Vec<os::power::Plan>)),
    InUse(os::privacy::InUse),
    Notes(os::notify::Event),
    Tray(os::tray::Event),
    Windows(os::wins::Change),
    Stats(os::stats::Stats, Option<Vec<os::stats::Process>>),
    Copied(Copied),
    /// Something has changed behind the glass on this screen, though no window has moved: behind the bar, and behind anything else.
    Changed(isize, bool, bool),
    /// The same at once and as a small picture of all that lies behind one piece of glass, and where on the screen that is.
    Glimpse(isize, crate::overlay::Slot, Rect, Pixels),
    /// The pointer moves with something dragged out of the stash.
    Dragged,
    /// It has been let go; `true` when somebody took it.
    Taken(bool),
    Icon(String, Option<Pixels>),
    /// The id and the name of an app that is gone, or what went wrong.
    Uninstalled(String, String, Result<(), String>),
    Apps(Vec<os::apps::App>),
    /// Installed apps changed on this computer.
    AppsChanged,
    /// What is pinned to the Windows taskbar.
    Pins(Vec<smooth_core::tasks::Shortcut>),
    Name(String, String),
    Recent(Vec<(String, String)>),
    Files(String, Vec<os::files::Hit>),
    Weather(Option<Weather>),
    Towns(Vec<Town>),
    Events(Vec<Event>),
    Github(Vec<(Date, u8, u32)>),
    Limits(Vec<Plan>, Found),
    Release(crate::update::Answer),
    /// How much of the new version is here, 0–1.
    Fetched(f32),
    /// It is in place, or what went wrong.
    Updated(Result<(), String>),
    /// The threads of T3 Code, if they could be read.
    Agents(Option<Vec<Agent>>),
    /// A small picture of the desktop, its colour, and larger ones for glass, by screen.
    Wallpaper(Pixels, Option<Color>, Vec<(isize, Pixels)>),
    /// The edge of a piece of glass, by the number it was asked for with.
    Edge(u64, Pixels),
    Behind(isize, Seen),
    Desk(isize, Learned),
    /// What is behind the bar of a screen can be shown as it moves, or no longer.
    Live(isize, crate::overlay::Slot, crate::live::State),
    /// Windows had to start the driver of the graphics card again while we were drawing on it.
    CardLost,
    /// Scenes, by their numbers, that have been blurred anew.
    Softened(isize, Vec<(u64, Scenery)>),
    Wallpapers(Vec<String>),
    ChosenIcon(String, String),
    /// Colour under the pointer while picking; `true` when it was clicked.
    Picked(Option<(Color, i32, i32, bool)>),
}

/// A way back to the interface's thread, which it wakes up.
#[derive(Clone)]
pub struct Link {
    tx: Sender<Msg>,
    host: isize,
    woken: Arc<AtomicBool>,
}
impl Link {
    pub fn new(host: isize) -> (Link, Receiver<Msg>) {
        let (tx, rx) = channel();
        (Link { tx, host, woken: Default::default() }, rx)
    }
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        // One wake-up is enough for any number of messages.
        if !self.woken.swap(true, SeqCst) {
            unsafe {
                let _ = PostMessageW(Some(hwnd(self.host)), crate::win::WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }
    /// Call before reading the messages.
    pub fn awake(&self) {
        self.woken.store(false, SeqCst);
    }
    pub fn post<T: 'static>(&self, wrap: fn(T) -> Msg) -> Post<T> {
        let me = Mutex::new(self.clone());
        Arc::new(move |v| me.lock().unwrap().send(wrap(v)))
    }
}

/// Loads pictures. Windows takes some 35 ms for one icon of a store app, hence several threads.
pub struct Loader(Sender<(String, Option<isize>)>);
impl Loader {
    pub fn new(link: &Link) -> Loader {
        let (tx, rx) = channel::<(String, Option<isize>)>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..4 {
            let (rx, link) = (rx.clone(), link.clone());
            thread("pictures", move || loop {
                let Ok((key, window)) = rx.lock().unwrap().recv() else { return };
                let p = crate::icons::load(&key, window);
                link.send(Msg::Icon(key, p));
            });
        }
        Loader(tx)
    }
    pub fn load(&self, key: String, window: Option<isize>) {
        let _ = self.0.send((key, window));
    }
}

pub struct Copied {
    pub kind: StashKind,
    pub picture: Option<Picture>,
    /// A small version of a screenshot, to show at once.
    pub small: Option<Pixels>,
}

/// Reads what was copied, when told that something was. Programs may take their time to hand it over,
/// and a big picture takes a while to save.
pub fn clips(link: &Link) -> Sender<()> {
    let (tx, rx) = channel::<()>();
    let link = link.clone();
    thread("clipboard", move || {
        let mut sequence = 0;
        while rx.recv().is_ok() {
            // Of several in a row only the last is still there.
            while rx.try_recv().is_ok() {}
            // What we copied ourselves is already where it belongs.
            if os::clipboard::owner() == link.host {
                continue;
            }
            // Asked first: the program may be gone once its picture has been read.
            let from = os::clipboard::owner_program().unwrap_or_default();
            let plain = |kind| Some(Copied { kind, picture: None, small: None });
            let c = os::clipboard::read_changed(0, &mut sequence).and_then(|c| match c {
                os::clipboard::Clip::Text(t) => plain(StashKind::Text(t)),
                os::clipboard::Clip::Files(f) => plain(StashKind::Files(f)),
                os::clipboard::Clip::Image(p) => keep_picture(&p, None, &from),
                os::clipboard::Clip::Png(b) => keep_picture(&os::image::decode(&b, 0).ok()?, Some(&b), &from),
            });
            if let Some(c) = c {
                link.send(Msg::Copied(c));
            }
        }
    });
    tx
}
/// The longer side of a picture that is looked at closely.
pub const BIG: u32 = 720;
/// Save a picture that was copied. It gets a name that says something wherever it is dragged to, in a
/// folder of its own.
fn keep_picture(p: &Pixels, png: Option<&[u8]>, from: &str) -> Option<Copied> {
    let shot = is_shot(from, os::keys::since_snip());
    let dir = data_dir().join("stash");
    // The same picture gets the same name, so copying it twice keeps it once.
    let sum = p.bgra.as_chunks::<8>().0.iter().fold(p.w as u64 * 31 + p.h as u64, |h, c| (h.rotate_left(5) ^ u64::from_le_bytes(*c)).wrapping_mul(0x517c_c1b7_2722_0a95));
    let own = dir.join(format!("{sum:016x}"));
    // Versions before 0.4 had no folders.
    let old = own.with_extension("png");
    let there = || std::fs::read_dir(&own).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "png"));
    let path = match Some(old).filter(|o| o.exists()).or_else(there) {
        Some(p) => p,
        None => {
            std::fs::create_dir_all(&own).ok()?;
            let what = if shot { tr("Screenshot") } else { tr("Picture") };
            let path = own.join(format!("{what} {}.png", date::stamp(os::util::local_now())));
            match png {
                Some(b) => smooth_core::store::write_atomic(&path, b).ok()?,
                None => os::image::save_png(&path, p).ok()?,
            }
            path
        }
    };
    let k = (BIG as f32 / p.w.max(p.h) as f32).min(1.0);
    Some(Copied {
        picture: Some(Picture { w: p.w, h: p.h, bytes: path.metadata().map_or(0, |m| m.len()), shot }),
        small: shot.then(|| p.shrink((p.w as f32 * k) as u32, (p.h as f32 * k) as u32)),
        kind: StashKind::Image(path.to_string_lossy().into_owned()),
    })
}

#[derive(Clone, Copy)]
pub struct StatsAsk {
    pub disks: bool,
    pub disk_activity: bool,
    pub top: Option<bool>,
}

/// Measures the computer when asked: `Some(true)` also lists what takes the most memory, `Some(false)` processor.
pub fn stats(link: &Link) -> Sender<StatsAsk> {
    let (tx, rx) = channel::<StatsAsk>();
    let link = link.clone();
    thread("stats", move || {
        let mut s = os::stats::Sampler::default();
        while let Ok(mut ask) = rx.recv() {
            while let Ok(next) = rx.try_recv() {
                ask = next;
            }
            let now = s.sample(ask.disks, ask.disk_activity);
            let list = match ask.top {
                Some(m) => Some(s.top(6, m)),
                None => {
                    s.clear_top();
                    None
                }
            };
            link.send(Msg::Stats(now, list));
        }
    });
    tx
}

static APPS: AtomicU64 = AtomicU64::new(0);
pub fn apps(link: &Link) {
    let link = link.clone();
    let turn = APPS.fetch_add(1, SeqCst) + 1;
    thread("apps", move || {
        // Quick to read, so the bar does not wait for the list of apps to have its pins.
        link.send(Msg::Pins(os::apps::taskbar_pins()));
        let mut v = os::apps::installed();
        for g in os::apps::steam() {
            // Keep the Start shortcut and let the manifest supply the game folder.
            if let Some(a) = v.iter_mut().find(|a| smooth_core::tasks::same_steam_game(&a.id, &a.name, &g.id, &g.name)) {
                if a.id == g.id && a.place.is_empty() {
                    a.place = g.place;
                }
            } else {
                v.push(g);
            }
        }
        v.sort_by_key(|a| a.name.chars().flat_map(|c| smooth_core::search::fold(c).to_lowercase()).collect::<String>());
        // A newer scan has started in the meantime.
        if APPS.load(SeqCst) == turn {
            link.send(Msg::Apps(v));
        }
    });
}
/// Remove an app, and tell when it is gone. An uninstaller asks questions and starts others to do the
/// work, so what counts is the list of Windows. After ten minutes nobody waits any more.
pub fn uninstall(link: &Link, a: os::apps::App) {
    let link = link.clone();
    thread("uninstall", move || {
        let there = || match &a.remove {
            Remove::Entry(e) => os::apps::listed(e),
            Remove::Steam(_) => os::apps::steam().iter().any(|g| g.id == a.id),
            _ => false,
        };
        let done = match os::apps::uninstall(&a.remove) {
            Ok(false) => return,
            Ok(true) => {
                let mut turns = 0;
                while there() {
                    turns += 1;
                    if turns > 300 {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
                Ok(())
            }
            Err(e) => Err(e),
        };
        link.send(Msg::Uninstalled(a.id, a.name, done));
    });
}
pub fn describe(link: &Link, exe: String) {
    let link = link.clone();
    thread("name", move || {
        let name = os::wins::describe(&exe);
        link.send(Msg::Name(exe, name));
    });
}
pub fn recent(link: &Link) {
    let link = link.clone();
    thread("recent", move || link.send(Msg::Recent(os::apps::recent(6))));
}
pub fn wallpapers(link: &Link) {
    let link = link.clone();
    thread("wallpapers", move || link.send(Msg::Wallpapers(os::wallpaper::choices(60))));
}

static QUERY: AtomicU64 = AtomicU64::new(0);
pub fn files(link: &Link, query: String) {
    let link = link.clone();
    let turn = QUERY.fetch_add(1, SeqCst) + 1;
    thread("files", move || {
        const MAX: usize = 8;
        // Something else may be typed in the meantime.
        let current = || QUERY.load(SeqCst) == turn;
        let mut hits = os::files::search(&query, MAX).unwrap_or_default();
        if current() {
            link.send(Msg::Files(query.clone(), hits.clone()));
        }
        if hits.len() < MAX && current() {
            let more = os::files::elsewhere(&query, MAX - hits.len());
            if !more.is_empty() && current() {
                hits.extend(more);
                link.send(Msg::Files(query, hits));
            }
        }
    });
}

pub fn weather(link: &Link, t: &Town) {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.3}&longitude={:.3}&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day&hourly=temperature_2m,weather_code,precipitation_probability&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=7",
        t.lat, t.lon
    );
    let link = link.clone();
    thread("weather", move || link.send(Msg::Weather(os::web::get(&url).ok().and_then(|j| feeds::weather(&j)))));
}
pub fn towns(link: &Link, name: &str) {
    // It knows `zh`, but not `zh-tw`.
    let lang = smooth_core::i18n::language_code().split('-').next().unwrap_or("en");
    let url = format!("https://geocoding-api.open-meteo.com/v1/search?count=6&language={lang}&name={}", smooth_core::search::encode(name));
    let link = link.clone();
    thread("towns", move || link.send(Msg::Towns(os::web::get(&url).map(|j| feeds::towns(&j)).unwrap_or_default())));
}
/// Calendars from last year to next year; a calendar that cannot be fetched keeps its last copy.
pub fn calendars(link: &Link, urls: Vec<String>) {
    let link = link.clone();
    thread("calendars", move || {
        let today = Date::of(os::util::local_now());
        let dir = data_dir().join("calendars");
        let _ = std::fs::create_dir_all(&dir);
        let mut all = vec![];
        for u in &urls {
            let copy = dir.join(format!("{:016x}.ics", hash(u)));
            let text = match os::web::get(u) {
                Ok(t) if t.contains("BEGIN:VCALENDAR") => {
                    let _ = smooth_core::store::write_atomic(&copy, t.as_bytes());
                    t
                }
                _ => std::fs::read_to_string(&copy).unwrap_or_default(),
            };
            all.extend(ics::events(&text, today.add(-60), today.add(370), &to_local));
        }
        all.sort_by_key(|e| e.start);
        link.send(Msg::Events(all));
    });
}
fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}
pub fn github(link: &Link, user: &str) {
    if user.is_empty() || !user.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return;
    }
    let url = format!("https://github.com/users/{user}/contributions");
    let link = link.clone();
    thread("github", move || {
        if let Ok(t) = os::web::get(&url) {
            link.send(Msg::Github(feeds::contributions(&t)));
        }
    });
}

/// Where the status line command leaves what Claude Code told it.
pub fn claude_file() -> PathBuf {
    data_dir().join("claude.json")
}
fn age(p: &std::path::Path) -> Option<i64> {
    Some(p.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}
/// What the search for limits came upon.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// A change to local sign-in state can mean a different account.
    pub codex_since: Option<i64>,
    /// Accounts T3 Code knows; `None` when it is not on this PC.
    pub t3: Option<usize>,
    /// The Claude app writes its limits down here.
    pub claude: bool,
    /// Accounts in each source of one's own.
    pub own: Vec<usize>,
}

/// Where T3 Code keeps the state of its providers, one file for each.
fn t3_files() -> Option<Vec<PathBuf>> {
    let dir = std::fs::read_dir(os::agents::root()?.join("caches")).ok()?;
    let mut v: Vec<_> = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    v.sort();
    Some(v)
}
pub fn agents(link: &Link) {
    let link = link.clone();
    thread("agents", move || {
        let rows = os::agents::root().and_then(|r| os::agents::read(&r));
        link.send(Msg::Agents(rows.map(|r| smooth_core::agents::agents(&r))));
    });
}
/// Reads the limits the tools left on this computer, and whatever else the settings name.
pub fn limits(link: &Link, cfg: &smooth_core::config::Ai) {
    let (link, cfg) = (link.clone(), cfg.clone());
    thread("limits", move || {
        let f = claude_file();
        let app = claude_app_file();
        let claude = app.is_some();
        let mut all = vec![];
        if cfg.claude {
            all.extend(std::fs::read_to_string(&f).ok().and_then(|t| usage::claude(&t, age(&f)?)));
            all.extend(app.and_then(claude_app));
        }
        let home = cfg.codex.then(codex_home).flatten();
        let codex_since = home.as_ref().and_then(|p| age(&p.join("auth.json")));
        if let Some(home) = &home {
            all.extend(codex(home.join("sessions"), codex_since));
        }
        let files = t3_files();
        let mut t3: Vec<Plan> = files.iter().flatten().filter_map(|f| usage::t3(&std::fs::read_to_string(f).ok()?)).collect();
        // It reads all accounts together, so one that stayed behind was removed there.
        let newest = t3.iter().map(|p| p.seen).max().unwrap_or(0);
        t3.retain(|p| p.seen > newest - 86400);
        let mut found = Found { codex_since, t3: files.map(|_| t3.len()), claude, own: vec![] };
        if cfg.t3 {
            all.extend(t3);
        }
        for s in &cfg.sources {
            let own = match s.starts_with("https://") {
                true => usage::own(&fetched(s), s, os::util::now()),
                false => std::fs::read_to_string(s).map(|t| usage::own(&t, s, age(s.as_ref()).unwrap_or(0))).unwrap_or_default(),
            };
            found.own.push(own.len());
            all.extend(own);
        }
        all = usage::merge(all);
        // Claude and Codex first, accounts of one service together.
        let maker: Vec<String> = all.iter().map(|p| p.maker.clone()).collect();
        all.sort_by_key(|p| match p.id.as_str() {
            "claude" => 0,
            "codex" => 1,
            _ => 2 + maker.iter().position(|m| *m == p.maker).unwrap_or(0),
        });
        // A slow custom source may have kept this worker alive across an account switch.
        if home.as_ref().and_then(|p| age(&p.join("auth.json"))) == codex_since {
            link.send(Msg::Limits(all, found));
        }
    });
}
/// A page, asked for at most every five minutes.
fn fetched(url: &str) -> String {
    static KEPT: Mutex<Vec<(String, Instant, String)>> = Mutex::new(vec![]);
    let mut kept = KEPT.lock().unwrap();
    if let Some(k) = kept.iter().find(|k| k.0 == url && k.1.elapsed().as_secs() < 290) {
        return k.2.clone();
    }
    let text = os::web::get(url).unwrap_or_default();
    kept.retain(|k| k.0 != url);
    kept.push((url.into(), Instant::now(), text.clone()));
    text
}
type Dated = (std::time::SystemTime, PathBuf);
/// In the folder of the Claude app: there is one for each edition of it.
fn claude_app_file() -> Option<Dated> {
    const NAME: &str = "plan-usage-history.json";
    let dir = |v: &str| std::env::var_os(v).map(PathBuf::from);
    let editions = std::fs::read_dir(dir("LOCALAPPDATA")?.join("Claude-Data")).into_iter().flatten().flatten().map(|e| e.path());
    let files = editions.chain(dir("APPDATA").map(|d| d.join("Claude"))).map(|d| d.join(NAME));
    files.filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f))).max_by_key(|f| f.0)
}
fn claude_app(f: Dated) -> Option<Plan> {
    // It is written a few times an hour and looked at more often.
    static KEPT: Mutex<Option<(Dated, String)>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap();
    if kept.as_ref().is_none_or(|k| k.0 != f) {
        let text = std::fs::read_to_string(&f.1).ok()?;
        *kept = Some((f, text));
    }
    usage::claude_app(&kept.as_ref()?.1, os::util::now())
}
fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("USERPROFILE")?).join(".codex")))
}
fn codex(root: PathBuf, since: Option<i64>) -> Option<Plan> {
    use std::io::{Read, Seek, SeekFrom};
    // Year, month, day: the newest folders are the last ones by name.
    let newest = |p: &PathBuf| {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        v.reverse();
        v
    };
    let days = newest(&root).into_iter().take(2).flat_map(|y| newest(&y).into_iter().take(2)).flat_map(|m| newest(&m).into_iter().take(4));
    let mut files: Vec<_> = days.take(6).flat_map(|d| newest(&d)).filter_map(|f| Some((age(&f)?, f))).collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.truncate(5);
    usage::newest_codex(&files, since, |f| {
        // The limits are repeated all the time, so the end of the file is enough.
        let mut f = std::fs::File::open(f).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(512 << 10))).ok()?;
        let mut b = vec![];
        f.read_to_end(&mut b).ok()?;
        Some(b)
    })
}

/// A picture of a part of the screen, in its pixels.
#[derive(Clone)]
pub struct Scenery {
    pub px: Arc<Pixels>,
    /// The same, each more blurred than the one before, for the way from the rim to the middle of the glass.
    pub steps: [Arc<Pixels>; 3],
    /// The same as the middle of light and of dark glass shows it.
    pub soft: [Arc<Pixels>; 2],
    pub at: Rect,
    /// The `Lens::blur` it was made with.
    pub blur: f32,
}
/// How the glass shows what is behind it: how far it is blurred, in pixels, and with which colours.
#[derive(Clone, Copy, PartialEq)]
pub struct Lens {
    pub blur: f32,
    /// For light glass and for dark.
    pub pals: [Palette; 2],
    /// The theme, and whether glass may differ from it where the other one is easier to read.
    pub dark: bool,
    pub adapt: bool,
    /// Windows blurs it, far and in colours of its own. These pictures are then only for finding out which colours suit it.
    pub frost: bool,
}
impl Lens {
    /// Blurred, a picture needs only a quarter of the pixels each way.
    const LESS: f32 = 4.0;
    pub fn new(st: &crate::state::State, scale: f32) -> Lens {
        let look = &st.cfg.look;
        let pals = [false, true].map(|dark| if dark == st.pal.dark { st.pal } else { Palette { cut: st.pal.cut, ..Palette::new(dark, st.tone, look.shade) } });
        Lens { blur: Self::sigma(look.blur, scale), pals, dark: st.pal.dark, adapt: look.adapt, frost: false }
    }
    fn sigma(blur: f32, scale: f32) -> f32 {
        (2.0 + 30.0 * blur) * scale
    }
    /// For glass that shows what Windows blurs.
    pub fn frosted(self, scale: f32) -> Lens {
        Lens { blur: Self::sigma(1.0, scale), frost: true, ..self }
    }
    pub fn theme(&self) -> Palette {
        self.pals[self.dark as usize]
    }
    pub fn scenery(&self, px: Arc<Pixels>, at: Rect) -> Scenery {
        let mut p = px.shrink((at.w / Self::LESS).ceil() as u32, (at.h / Self::LESS).ceil() as u32);
        let full = (self.blur * p.w as f32 / at.w).round().max(1.0) as usize;
        let less = |part: f32| {
            let mut p = p.clone();
            p.blur((full as f32 / part).round().max(1.0) as usize);
            Arc::new(p)
        };
        // Made smaller it is a little soft already. From there each is as many times as soft as the one before.
        let sharp = Arc::new(p.clone());
        let steps = if self.frost { [sharp.clone(), sharp.clone(), sharp] } else { [sharp, less(6.0), less(2.4)] };
        p.blur(full);
        let soft = self.pals.map(|pal| {
            let bgra = p.bgra.as_chunks::<4>().0.iter().flat_map(|q| {
                let q = [q[0], q[1], q[2]].map(|v| v as f32 / 255.0);
                let c = if self.frost { optics::frosted(q, pal.dark) } else { optics::seen(q, &pal) }.map(|v| (v * 255.0).round() as u8);
                [c[0], c[1], c[2], 255]
            });
            Arc::new(Pixels { w: p.w, h: p.h, bgra: bgra.collect() })
        });
        Scenery { px, steps, soft, at, blur: self.blur }
    }
    /// The colours for glass that lies at `at` in front of this. `was`: the ones it has.
    pub fn suit(&self, s: &Scenery, at: Rect, was: Option<&Palette>) -> Palette {
        let tint = self.theme().tint.0;
        let under = |c: Color, t: Color| c.mix(t.alpha(1.0), t.a);
        let all = points(&s.px, s.at, at);
        let n = all.len() as f32;
        let (mut light, mut murk) = (0.0, 0.0);
        for l in all.iter().map(|c| under(*c, tint).luminance()) {
            light += l / n;
            murk += (l < 0.08) as u8 as f32 / n;
        }
        let was_dark = was.map_or(self.dark, |w| w.dark);
        let dark = if self.adapt { Palette::suits_dark(light, self.dark, was_dark) || !Palette::suits_light(murk, self.dark, was_dark) } else { self.dark };
        let pal = self.pals[dark as usize];
        let mut all = points(&s.soft[dark as usize], s.at, at);
        for c in &mut all {
            *c = under(*c, pal.tint.0);
        }
        let sum = all.iter().fold([0.0; 3], |a, c| [a[0] + c.r, a[1] + c.g, a[2] + c.b]);
        all.sort_by(|a, b| a.luminance().total_cmp(&b.luminance()));
        let worst = all[if dark { all.len() - 1 - all.len() / 50 } else { all.len() / 50 }];
        let new = pal.over(Color { r: sum[0] / n, g: sum[1] / n, b: sum[2] / n, a: 1.0 }, worst);
        was.filter(|w| !new.unlike(w)).copied().unwrap_or(new)
    }
}
/// How bright a place is all over, to see whether anything moves there.
pub fn lights(s: &Scenery, at: Rect) -> Vec<f32> {
    points(&s.px, s.at, at).iter().map(|c| c.luminance()).collect()
}
/// Colours all over a part of a picture. `of`: what the picture shows, `at`: the part of it.
fn points(p: &Pixels, of: Rect, at: Rect) -> Vec<Color> {
    const N: (u32, u32) = (32, 12);
    let to = |v: f32, max: u32| (v.max(0.0) as u32).min(max - 1);
    let one = |i: u32| {
        let x = (at.x + at.w * ((i % N.0) as f32 + 0.5) / N.0 as f32 - of.x) / of.w * p.w as f32;
        let y = (at.y + at.h * ((i / N.0) as f32 + 0.5) / N.1 as f32 - of.y) / of.h * p.h as f32;
        let k = ((to(y, p.h) * p.w + to(x, p.w)) * 4) as usize;
        let c = |n: usize| p.bgra[k + n] as f32 / 255.0;
        Color { r: c(2), g: c(1), b: c(0), a: 1.0 }
    };
    (0..N.0 * N.1).map(one).collect()
}
/// What came of a look past our own glass.
pub enum Seen {
    New(Scenery),
    /// Nothing has changed since the last time.
    Same,
    /// Windows does not let us.
    Nothing,
}
/// A piece of glass that lies still and wants to know what its edge looks like.
pub struct Ask {
    pub number: u64,
    pub glass: Rect,
    pub radius: f32,
    pub scale: f32,
    /// Half as sharp and four times as fast, for glass that is being moved.
    pub quick: bool,
    pub pal: Palette,
    pub behind: Scenery,
    /// For glass that shows what Windows blurs: see `optics::ring`.
    pub frost: bool,
}
pub fn picture(p: &Pixels, at: Rect) -> optics::Behind<'_> {
    optics::Behind { w: p.w, h: p.h, bgra: &p.bgra, at }
}
/// Takes a few milliseconds, once, and then nothing until the glass has moved.
pub fn edge(link: &Link, a: Ask) {
    let link = link.clone();
    thread("edge", move || {
        link.send(Msg::Edge(a.number, a.paint()));
    });
}
impl Ask {
    pub fn paint(&self) -> Pixels {
        if self.frost {
            return self.ring();
        }
        let a = self;
        let b = &a.behind;
        let k = if a.quick { 0.5 } else { 1.0 };
        let glass = a.glass.scale(k);
        let bgra = optics::edge(
            glass,
            a.radius * k,
            a.scale * k,
            &[&b.px, &b.steps[0], &b.steps[1], &b.steps[2]].map(|p| picture(p, b.at.scale(k))),
            &picture(&b.soft[a.pal.dark as usize], b.at.scale(k)),
            &a.pal,
        );
        Pixels { w: glass.w.round() as u32, h: glass.h.round() as u32, bgra }
    }
    fn ring(&self) -> Pixels {
        let k = if self.quick { 0.5 } else { 1.0 };
        let (all, of) = (&self.behind.px, self.behind.at);
        // Only the part around the glass, which may be a small one of the whole desktop.
        let (sx, sy) = (all.w as f32 / of.w, all.h as f32 / of.h);
        let blurs = self.pal.cut.blurs(self.scale);
        let more = -(self.pal.cut.wide * self.scale + blurs[1] * 2.9);
        let near = self.glass.inset(more, more).offset(-of.x, -of.y);
        let to = |v: f32, max: u32| v.clamp(0.0, max as f32 - 1.0) as u32;
        let (x0, y0) = (to(near.x * sx, all.w), to(near.y * sy, all.h));
        let (x1, y1) = (to((near.right() * sx).ceil(), all.w) + 1, to((near.bottom() * sy).ceil(), all.h) + 1);
        let (x1, y1) = (x1.max(x0 + 1), y1.max(y0 + 1));
        let row = |y: u32| ((y * all.w + x0) * 4) as usize..((y * all.w + x1) * 4) as usize;
        let sharp = Pixels { w: x1 - x0, h: y1 - y0, bgra: (y0..y1).flat_map(|y| all.bgra[row(y)].iter().copied()).collect() };
        let at = rect(of.x + x0 as f32 / sx, of.y + y0 as f32 / sy, sharp.w as f32 / sx, sharp.h as f32 / sy);
        let small = sharp.shrink((at.w / Lens::LESS).ceil() as u32, (at.h / Lens::LESS).ceil() as u32);
        let soft = blurs.map(|px| {
            // Three passes of a box this wide are nearly a Gaussian of that width.
            let sigma = px * small.w as f32 / at.w;
            let mut p = small.clone();
            p.blur((((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round().max(1.0) as usize);
            p
        });
        let glass = self.glass.scale(k);
        let bgra = optics::ring(glass, self.radius * k, self.scale * k, &[&sharp, &soft[0], &soft[1]].map(|p| picture(p, at.scale(k))), &self.pal);
        Pixels { w: glass.w.round() as u32, h: glass.h.round() as u32, bgra }
    }
}
/// A place on a screen to look at without our own windows.
pub struct Look {
    pub monitor: isize,
    pub ours: [isize; 2],
    /// Where the screen is on the desktop, and the place in its pixels.
    pub origin: (i32, i32),
    pub at: Rect,
    pub lens: Lens,
    pub last: Option<Scenery>,
    /// Look only at what lies beside these places, where our glass is, and leave the windows alone.
    pub beside: Option<Vec<Rect>>,
}
/// Put what is nearest beside it into every place of a picture that nothing is known about. `false` where nothing is known at all.
/// `of`: the part of the screen the picture shows.
fn fill(p: &mut Pixels, of: Rect, holes: &[Rect]) -> bool {
    let (w, h) = (p.w as usize, p.h as usize);
    let (kx, ky) = (of.w / w as f32, of.h / h as f32);
    const FAR: u32 = u32::MAX / 2;
    // How far away the nearest known point is, and which.
    let mut near: Vec<(u32, u32)> = (0..w * h).map(|i| (0, i as u32)).collect();
    for r in holes {
        let to = |v: f32, max: usize| v.clamp(0.0, max as f32) as usize;
        for y in to((r.y - of.y) / ky, h)..to(((r.bottom() - of.y) / ky).ceil(), h) {
            for x in to((r.x - of.x) / kx, w)..to(((r.right() - of.x) / kx).ceil(), w) {
                near[y * w + x].0 = FAR;
            }
        }
    }
    if near.iter().all(|n| n.0 == FAR) {
        return false;
    }
    let step = |near: &mut Vec<(u32, u32)>, i: usize, from: usize| {
        if near[from].0 + 1 < near[i].0 {
            near[i] = (near[from].0 + 1, near[from].1);
        }
    };
    for i in 0..w * h {
        if i % w > 0 {
            step(&mut near, i, i - 1);
        }
        if i >= w {
            step(&mut near, i, i - w);
        }
    }
    for i in (0..w * h).rev() {
        if i % w + 1 < w {
            step(&mut near, i, i + 1);
        }
        if i + w < w * h {
            step(&mut near, i, i + w);
        }
    }
    for (i, n) in near.iter().enumerate().filter(|(_, n)| n.0 > 0) {
        let q = n.1 as usize * 4;
        p.bgra.copy_within(q..q + 4, i * 4);
    }
    true
}
pub fn behind(link: &Link, l: Look) {
    let link = link.clone();
    thread("behind", move || {
        let (x, y, w, h) = (l.origin.0 + l.at.x as i32, l.origin.1 + l.at.y as i32, l.at.w as i32, l.at.h as i32);
        // As with the desktop picture, half the size will do. To judge the light much less is enough.
        let p = match &l.beside {
            None => crate::win::without(l.ours, (x, y, w, h)).map(|p| p.shrink(p.w / 2, p.h / 2)),
            Some(own) => {
                let p = smooth_platform::image::screen(x, y, w, h).map(|p| p.shrink(p.w / 8, p.h / 8));
                p.and_then(|mut p| fill(&mut p, l.at, own).then_some(p))
            }
        };
        let seen = match p {
            None => Seen::Nothing,
            Some(p) if l.last.is_some_and(|b| b.at == l.at && b.px.bgra == p.bgra) => Seen::Same,
            Some(p) => Seen::New(l.lens.scenery(Arc::new(p), l.at)),
        };
        link.send(Msg::Behind(l.monitor, seen));
    });
}

/// A picture of a part of the screen, and the places in it where anything but the desktop was to be seen.
#[derive(Clone)]
pub struct Bare {
    pub px: Arc<Pixels>,
    pub at: Rect,
    pub holes: Vec<Rect>,
}
/// Find out how the desktop looks with its icons: they are not in the picture it is made from.
pub struct Learn {
    pub monitor: isize,
    pub origin: (i32, i32),
    pub size: (f32, f32),
    /// The desktop picture, and all that is known by now.
    pub wall: Arc<Pixels>,
    pub desk: Arc<Pixels>,
    /// What was seen before glass came to lie there.
    pub bare: Vec<Bare>,
    /// Where our glass is with its shadow, and how far that of a window goes. `None`: do not look at the screen, for the glass is moving.
    pub own: Option<(Vec<Rect>, f32)>,
    pub lens: Lens,
}
pub struct Learned {
    pub wall: Arc<Pixels>,
    /// How many of the pictures are in it, and where our glass was if the screen is, too.
    pub bare: usize,
    pub own: Option<Vec<Rect>>,
    /// `None` if there is nothing new.
    pub desk: Option<Scenery>,
}
pub fn learn(link: &Link, l: Learn) {
    let link = link.clone();
    thread("desk", move || {
        let mut desk = l.bare.iter().fold(None, |new: Option<Pixels>, b| learned(new.as_ref().unwrap_or(&l.desk), l.size, &b.px, b.at, &b.holes).or(new));
        if let Some((own, more)) = &l.own {
            let there = crate::live::windows();
            let p = smooth_platform::image::screen(l.origin.0, l.origin.1, l.size.0 as i32, l.size.1 as i32);
            // Whatever is just going somewhere would be taken for a part of the desktop.
            if let Some(p) = p.filter(|_| crate::live::windows() == there) {
                let windows = there.iter().map(|t| t.at.offset(-l.origin.0 as f32, -l.origin.1 as f32).inset(-more, -more));
                let holes: Vec<Rect> = own.iter().copied().chain(windows).collect();
                let new = learned(desk.as_ref().unwrap_or(&l.desk), l.size, &p.shrink(p.w / 2, p.h / 2), rect(0.0, 0.0, l.size.0, l.size.1), &holes);
                desk = new.or(desk);
            }
        }
        let desk = desk.map(|p| l.lens.scenery(Arc::new(p), rect(0.0, 0.0, l.size.0, l.size.1)));
        link.send(Msg::Desk(l.monitor, Learned { wall: l.wall, bare: l.bare.len(), own: l.own.map(|o| o.0), desk }));
    });
}
/// The desktop with what a picture of `at` shows of it, outside of the holes. `None` if that is nothing new. `screen`: the size of
/// all that `desk` shows.
fn learned(desk: &Pixels, screen: (f32, f32), seen: &Pixels, at: Rect, holes: &[Rect]) -> Option<Pixels> {
    let (kx, ky) = (screen.0 / desk.w as f32, screen.1 / desk.h as f32);
    let (sx, sy) = (seen.w as f32 / at.w, seen.h as f32 / at.h);
    let to = |v: f32, max: u32| v.clamp(0.0, max as f32) as u32;
    let mut new: Option<Pixels> = None;
    for y in to((at.y / ky).ceil(), desk.h)..to((at.bottom() / ky).floor(), desk.h) {
        for x in to((at.x / kx).ceil(), desk.w)..to((at.right() / kx).floor(), desk.w) {
            let (px, py) = ((x as f32 + 0.5) * kx, (y as f32 + 0.5) * ky);
            if holes.iter().any(|w| w.contains(px, py)) {
                continue;
            }
            let (u, v) = ((((px - at.x) * sx) as u32).min(seen.w - 1), (((py - at.y) * sy) as u32).min(seen.h - 1));
            let (from, to) = (((v * seen.w + u) * 4) as usize, ((y * desk.w + x) * 4) as usize);
            let c = &seen.bgra[from..from + 4];
            if (0..3).any(|i| new.as_ref().unwrap_or(desk).bgra[to + i].abs_diff(c[i]) > 6) {
                new.get_or_insert_with(|| desk.clone()).bgra[to..to + 4].copy_from_slice(c);
            }
        }
    }
    new
}

/// Scenes that are blurred in another way than the glass is meant to be by now.
pub struct Soften {
    pub monitor: isize,
    pub lens: Lens,
    pub views: Vec<(u64, Arc<Pixels>, Rect)>,
}
pub fn soften(link: &Link, s: Soften) {
    let link = link.clone();
    thread("soften", move || link.send(Msg::Softened(s.monitor, s.views.into_iter().map(|(id, px, at)| (id, s.lens.scenery(px, at))).collect())));
}

/// `screens`: the ones with glass, as id, x, y, width, height.
pub fn wallpaper(link: &Link, main: (i32, i32), screens: Vec<(isize, i32, i32, i32, i32)>) {
    let link = link.clone();
    thread("wallpaper", move || {
        let small = os::wallpaper::pixels(&os::wallpaper::current(main.0, main.1), 320, 180);
        let accent = smooth_core::color::accent(&small.rgba());
        // Half the size is sharp enough for what is bent, and a quarter of the memory.
        let sharp: Vec<_> =
            screens.into_iter().map(|(id, x, y, w, h)| (id, os::wallpaper::pixels(&os::wallpaper::current(x + w / 2, y + h / 2), (w / 2).max(1) as u32, (h / 2).max(1) as u32))).collect();
        link.send(Msg::Wallpaper(small, accent, sharp));
    });
}

/// Let the user choose a picture for an app.
pub fn choose_icon(link: &Link, id: String) {
    let link = link.clone();
    thread("icon", move || {
        if let Some(p) = crate::pick::file() {
            link.send(Msg::ChosenIcon(id, p));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_core::rect;
    /// Our own glass is in the way. What lies beside it has to stand in for what is behind.
    #[test]
    fn a_hole_takes_on_what_is_beside_it() {
        let row = |y: u32| (0..16u32).flat_map(move |x| if y < 4 && x < 8 { [200, 200, 200, 255] } else { [10, 10, 10, 255] });
        let mut p = Pixels { w: 16, h: 8, bgra: (0..8).flat_map(row).collect() };
        let was = p.bgra.clone();
        // The picture shows 32 by 16 pixels of the screen, from 100, 50.
        let of = rect(100.0, 50.0, 32.0, 16.0);
        assert!(fill(&mut p, of, &[rect(104.0, 54.0, 4.0, 4.0)]));
        assert_eq!(p.bgra, was, "the same light on all sides");
        assert!(fill(&mut p, of, &[rect(100.0, 50.0, 32.0, 10.0)]));
        assert!(p.bgra.as_chunks::<4>().0.iter().all(|q| *q == [10, 10, 10, 255]));
        assert!(!fill(&mut p, of, &[rect(0.0, 0.0, 500.0, 500.0)]), "nothing is known");
    }
    #[test]
    fn icons_are_learned_where_nothing_is_in_the_way() {
        let plain = |w: u32, h: u32, v: u8| Pixels { w, h, bgra: [v; 4].repeat((w * h) as usize) };
        // Half the size of the screen, and a look at a part of it, with a window over its right side.
        let desk = plain(100, 50, 40);
        let at = rect(40.0, 20.0, 80.0, 40.0);
        let window = rect(80.0, 0.0, 120.0, 100.0);
        let new = learned(&desk, (200.0, 100.0), &plain(40, 20, 200), at, &[window]).unwrap();
        let v = |x: u32, y: u32| new.bgra[((y * 100 + x) * 4) as usize];
        assert_eq!((v(20, 10), v(39, 29), v(41, 15), v(19, 15), v(30, 9)), (200, 200, 40, 40, 40));
        assert!(learned(&new, (200.0, 100.0), &plain(40, 20, 200), at, &[window]).is_none(), "nothing new");
    }
    /// Settings opened over icons and carried away from there: far off, the edge has to bend the same as if it had opened there.
    #[test]
    fn the_edge_shows_the_icons_wherever_the_glass_is_carried() {
        // A screen of 1600 by 900 with a sky and rows of white icons, and the picture of the sky alone, both at half the size.
        let sky = |i: usize| [30 + (i / 800 / 4) as u8, 60, 160, 255];
        let icon = |i: usize| i % 800 % 60 > 25 && i / 800 % 60 > 25;
        let wall = Arc::new(Pixels { w: 800, h: 450, bgra: (0..800 * 450).flat_map(sky).collect() });
        let real = Pixels { w: 800, h: 450, bgra: (0..800 * 450).flat_map(|i| if icon(i) { [250; 4] } else { sky(i) }).collect() };
        let (all, size) = (rect(0.0, 0.0, 1600.0, 900.0), (1600.0, 900.0));
        // Before it opened, the place and 40 pixels around it were looked at. Then the screen, with the glass in the way.
        let open = rect(400.0, 200.0, 700.0, 500.0);
        let near = open.inset(-40.0, -40.0);
        let part = (near.y as usize / 2..near.bottom() as usize / 2).flat_map(|y| &real.bgra[(y * 800 + near.x as usize / 2) * 4..(y * 800 + near.right() as usize / 2) * 4]);
        let shot = Pixels { w: near.w as u32 / 2, h: near.h as u32 / 2, bgra: part.copied().collect() };
        let mut now = real.clone();
        for (i, c) in now.bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if open.contains((i % 800 * 2) as f32, (i / 800 * 2) as f32) {
                *c = [0, 255, 0, 255];
            }
        }
        let desk = learned(&wall, size, &shot, near, &[]).unwrap();
        let desk = learned(&desk, size, &now, all, &[open.inset(-20.0, -20.0)]).unwrap();
        let lens = Lens { frost: true, ..lens(true) };
        let edge = |p: &Pixels, glass: Rect| {
            let behind = lens.scenery(Arc::new(p.clone()), all);
            Ask { number: 0, glass, radius: 24.0, scale: 1.0, quick: false, pal: lens.pals[1], behind, frost: true }.paint()
        };
        let far = |a: &Pixels, b: &Pixels| a.bgra.iter().zip(&b.bgra).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        for at in [open, open.offset(60.0, 0.0), open.offset(-250.0, 130.0), open.offset(480.0, -190.0)] {
            let right = edge(&real, at);
            assert!(far(&edge(&desk, at), &right) < 8, "at {at:?}");
            assert!(far(&edge(&wall, at), &right) > 40, "without the icons it is another edge");
        }
    }
    fn lens(dark: bool) -> Lens {
        Lens { blur: 17.0, pals: [false, true].map(|d| Palette::new(d, smooth_core::color::rgb(0x7aa2f7), 0.0)), dark, adapt: true, frost: false }
    }
    #[test]
    fn glass_takes_the_colours_that_can_be_read_where_it_is() {
        // White on the left, nearly black on the right.
        let (w, h) = (200u32, 100u32);
        let bgra = (0..w * h).flat_map(|i| if i % w < 100 { [255; 4] } else { [30, 20, 20, 255] }).collect();
        let all = smooth_core::rect(0.0, 0.0, 400.0, 200.0);
        for theme in [true, false] {
            let l = lens(theme);
            let s = l.scenery(Arc::new(Pixels { w, h, bgra: Vec::clone(&bgra) }), all);
            let white = l.suit(&s, smooth_core::rect(10.0, 20.0, 100.0, 60.0), None);
            assert!(!white.dark && white.pale && white.halo.a == 0.0);
            let black = l.suit(&s, smooth_core::rect(290.0, 20.0, 100.0, 60.0), Some(&white));
            assert!(black.dark && black.halo.a == 0.0);
            let fixed = Lens { adapt: false, ..l };
            assert_eq!(fixed.suit(&s, smooth_core::rect(10.0, 20.0, 100.0, 60.0), None).dark, theme);
        }
    }
    #[test]
    fn what_is_behind_is_really_blurred_and_keeps_its_colour() {
        // Thin black and orange stripes over a whole screen, at half its size as always.
        let (w, h) = (960u32, 540u32);
        let bgra = (0..w * h).flat_map(|i| if i % w / 4 % 2 == 0 { [0, 0, 0, 255] } else { [0, 128, 255, 255] }).collect();
        let t = std::time::Instant::now();
        let s = lens(true).scenery(Arc::new(Pixels { w, h, bgra }), smooth_core::rect(0.0, 0.0, 1920.0, 1080.0));
        println!("a whole screen: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        let soft = &s.soft[1];
        assert_eq!((soft.w, soft.h), (480, 270));
        let row = &soft.bgra[135 * 480 * 4..][100 * 4..200 * 4];
        let red: Vec<u8> = row.as_chunks::<4>().0.iter().map(|p| p[2]).collect();
        assert!(red.iter().max().unwrap() - red.iter().min().unwrap() < 8, "{red:?}");
        assert!(row[2] > 110 && row[0] < 20, "not grey: {:?}", &row[..4]);
    }
}
