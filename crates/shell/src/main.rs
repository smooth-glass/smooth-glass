#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod acts;
mod app;
mod clips;
mod diag;
mod drop;
mod frame;
mod fuse;
mod guard;
mod icons;
mod input;
mod install;
mod jobs;
mod layout;
mod live;
mod overlay;
mod pace;
mod pick;
mod render;
mod search;
mod state;
mod surface;
mod take;
mod ui;
mod uia;
mod update;
mod views;
mod win;

use smooth_platform::{taskbar, util};
use std::time::{Duration, Instant};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::HiDpi::*;

const HELP: &str = "smooth-glass [option]
  (nothing)     start, or open the settings of the running copy; another version takes its place
  --try         start beside the Windows taskbar: nothing is hidden, no keys are taken
  --quit        end the running copy
  --restore     bring the Windows taskbar back
  --install     copy to your programs, with a shortcut
  --uninstall   remove that copy
  --measure name seconds [panel]
                write down what the running copy costs while a window moves behind it
  --version";

/// How long to wait for Explorer where there is nothing else to do.
const PATIENCE: Duration = Duration::from_secs(2);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map_or("", |s| s.as_str());
    let first = arg(0);
    if matches!(first, "--render" | "--help" | "-h" | "/?" | "--version") {
        // A program without a console can still write to the one it was started from.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    let end = |r: windows::core::Result<()>| {
        if let Err(e) = r {
            install::failed(&e);
            std::process::exit(1);
        }
    };
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    smooth_core::i18n::set_language(util::system_look().language);
    match first {
        "" | "--try" => run(first == "--try"),
        "--render" => {
            if let Err(e) = render::run(&args[1..]) {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "--guard" => guard::detach(arg(1).parse().unwrap_or(0)),
        "--watch" => guard::watch(arg(1).parse().unwrap_or(0)),
        "--handover" => update::hand_over(arg(1).parse().unwrap_or(0), arg(2), &args[3.min(args.len())..]),
        "--restore" => taskbar::restore(),
        "--quit" => {
            // Come back only when it is gone, so that whatever follows can start a new one.
            if let Some(pid) = win::call(win::Call::Quit) {
                guard::ended(pid, Duration::from_secs(10));
            }
        }
        "--install" => end(install::install()),
        "--uninstall" => end(install::uninstall()),
        "--claude-statusline" => install::claude_line(),
        "--measure" => diag::measure(arg(1), arg(2).parse().unwrap_or(15), arg(3) == "panel"),
        "--version" => println!("{} {}", smooth_core::APP, env!("CARGO_PKG_VERSION")),
        "--help" | "-h" | "/?" => println!("{HELP}"),
        other => {
            eprintln!("unknown option: {other}\n{HELP}");
            std::process::exit(2);
        }
    }
}

/// See to it that this is the only copy. `false` if another one stays.
fn make_way() -> bool {
    let start = Instant::now();
    let mut since = start;
    while !guard::alone() {
        // Whoever starts another version wants that one, and need not know how to end the first. It leaves by itself, with all it has to
        // keep, and is never forced to.
        if win::other() {
            let gone = win::call(win::Call::Quit).is_none_or(|pid| guard::ended(pid, Duration::from_secs(10)));
            // One that nobody may speak to counts as gone and is still there. That must not go on for ever.
            if !gone || start.elapsed() > Duration::from_secs(15) {
                // A test has nobody who could close this.
                if std::env::var_os("SMOOTH_GLASS_TEST").is_none() {
                    install::tell(smooth_core::i18n::tr("Smooth Glass is still running"));
                }
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
            since = Instant::now();
            continue;
        }
        // The other copy may be about to end. Then this one takes its place.
        match win::call(win::Call::Show) {
            Some(pid) if !guard::ended(pid, Duration::from_millis(1500)) => return false,
            _ if since.elapsed() > Duration::from_secs(5) => return false,
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    true
}
fn run(trial: bool) {
    if !make_way() {
        return;
    }
    let var = |k: &str| std::env::var(k).ok();
    let screens = var("SMOOTH_GLASS_SCREEN").map_or(0, |s| s.split(',').filter_map(|n| n.trim().parse::<u32>().ok()).filter(|n| *n < 32).fold(0, |bits, n| bits | 1 << n));
    let how = app::Run { trial, hands_off: var("SMOOTH_GLASS_TEST").is_some(), screens };
    // A copy that did not end properly may have left the taskbar hidden.
    if !trial || taskbar::hidden() {
        taskbar::give_back(PATIENCE);
    }
    if !trial {
        guard::start();
    }
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let text = format!("{} {}\n{p}\n{}\n", smooth_core::APP, env!("CARGO_PKG_VERSION"), std::backtrace::Backtrace::force_capture());
        let _ = std::fs::write(util::data_dir().join("crash.txt"), text);
        before(p);
    }));
    let ended = std::panic::catch_unwind(|| app::start(how));
    fuse::left();
    match ended {
        Ok(Ok(())) => {
            if fuse::blown() {
                install::tell(smooth_core::i18n::tr("The desktop became slow, so Smooth Glass has closed itself. Nothing is left running."));
            }
        }
        Ok(Err(e)) => {
            taskbar::give_back(PATIENCE);
            install::failed(&e);
            std::process::exit(1);
        }
        Err(_) => {
            taskbar::give_back(PATIENCE);
            std::process::exit(guard::PANIC as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    /// Another copy, as far as one can tell from outside. It leaves when it is asked to, but takes its time.
    #[test]
    #[ignore = "started by the test below"]
    fn stand_in() {
        assert!(guard::alone());
        win::register().unwrap();
        let host = win::host().unwrap();
        if std::env::var_os("SMOOTH_GLASS_BUILD").is_some() {
            win::pass_for_another(host);
        }
        std::fs::write(smooth_platform::util::data_dir().join("ready"), "").unwrap();
        for _ in 0..1000 {
            while let Some(e) = win::next() {
                if matches!(e, win::Ev::Call(win::Call::Quit)) {
                    std::thread::sleep(Duration::from_millis(400));
                    return;
                }
            }
            win::pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    #[ignore = "started by the test below"]
    fn newcomer() {
        assert!(make_way(), "the other one stays");
        assert!(!win::there());
    }
    #[test]
    fn another_version_takes_the_place_of_the_one_that_is_running() {
        let home = std::env::temp_dir().join(format!("smooth-glass-place-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let start = |what: &str, other: bool| -> Child {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", what, "--ignored"]).env("SMOOTH_GLASS_HOME", &home).env("SMOOTH_GLASS_TEST", "1").env_remove("SMOOTH_GLASS_BUILD");
            if other {
                c.env("SMOOTH_GLASS_BUILD", "1");
            }
            c.spawn().unwrap()
        };
        for other in [true, false] {
            let _ = std::fs::remove_file(home.join("ready"));
            let mut first = start("tests::stand_in", other);
            // On a busy computer that takes a while.
            for _ in 0..200 {
                if home.join("ready").exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let mut second = start("tests::newcomer", false);
            assert_eq!(second.wait().unwrap().success(), other, "another build: {other}");
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(first.try_wait().unwrap().is_some_and(|s| s.success()), other, "it has ended by itself: {other}");
            let _ = first.kill();
            let _ = first.wait();
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
