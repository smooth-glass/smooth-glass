<p align="center"><img src="docs/images/icon.png" width="128" alt="A drop of glass that bends a coloured bar behind it"></p>
<h1 align="center">Smooth Glass</h1>
<p align="center">A glass taskbar for Windows 11 that bends the light behind it.</p>
<p align="center"><a href="https://github.com/smooth-glass/smooth-glass/releases/latest">Download</a> · <a href="CHANGELOG.md">What is new</a> · <a href="README.es.md">Español</a></p>

<p align="center"><a href="docs/video/smooth-glass-launch.mp4?raw=true"><img src="docs/images/launch.webp" width="100%" alt="The launch film: glass over coloured rings, and the home panel opening from the bar"></a><br>
<a href="docs/video/smooth-glass-launch.mp4?raw=true">Watch the launch film (30 seconds, with sound)</a></p>

> **Smooth Glass is a modified version of [Smooth](https://github.com/fursonek/smooth) by fursonek**, made from its version 0.6.0 in December 2026. It is not
> an official version, and the authors of Smooth neither made nor endorse the changes. For the original, go to
> [fursonek/smooth](https://github.com/fursonek/smooth).

<p align="center"><img src="docs/images/bar.jpg" width="100%" alt="The bar"></p>
<p align="center"><img src="docs/images/home.jpg" width="29%" alt="The home panel"> <img src="docs/images/quick.jpg" width="38%" alt="Quick settings"> <img src="docs/images/start.jpg" width="31%" alt="Start"></p>

The pictures above, but for the film, are drawn by the program itself (`--render`), with made-up data. The interface in the film is recreated.

It takes the place of the taskbar, the Start menu, Alt+Tab and the quick settings. One native program written in Rust: no browser
engine, no background service, no account.

> **State: 0.1, a beta.** Expect rough edges. `smooth-glass --try` starts it next to the normal taskbar and changes nothing, so start with that.

## What is different from Smooth

The animations are recreations drawn for this page, with made-up data.

- **Glass that bends light.** The edge of every island and panel bends what is behind it after Snell's law, with an index of its own for red, green
  and blue, so lines get coloured seams. How much the rim mirrors follows Fresnel.

  ![A ray of light enters glass; red, green and blue each bend by their own amount](docs/images/bend.gif)

- **No grey.** The glass is clear and takes its colours from the screen. *Settings → Appearance* has a slider for the blur and one for a tint. Glass and
  text turn light or dark after what is behind them.

  ![A light window slides behind the bar; the glass turns light and its text dark](docs/images/clear.gif)

- **Drops.** What you hold of a slider or a switch becomes a drop of clear glass, and an island gives a little when it opens.

  ![The blur slider is dragged; its bead becomes a drop of clear glass](docs/images/drops.gif)

- **What moves behind the glass**, on trial and off at first: windows behind the bar and the panels are seen through the glass as they move.

  ![A window moves behind quick settings and is seen through the glass](docs/images/live.gif)

- **Glass around windows**, on trial and off at first: a frame around the window in use. The other program is never touched.
- **A bar that can step aside.** It floats above maximised windows, and a button puts it away.

  ![A click on the corner button puts the bar away; another brings it back](docs/images/aside.gif)

- **Night light with one click**, a **diagnostics mode**, and the Spanish of Spain written anew.
- **On its own.** Its settings, its updates, its shortcut and its entry in *Installed apps* are separate from those of Smooth.

![Settings: the blur, the tint and what is on trial](docs/images/appearance.jpg)

## What it does

Nearly all of this is the work of the authors of Smooth. What is different here is above.

**The bar** has one island per thing: apps, date and weather, memory, processor, disks, network, AI plan limits, GitHub
activity, screen time, wallpaper. Drag islands and apps to reorder them. Icons grow under the pointer, windows show live
previews that can be dragged to where the window should go, a program that wants you turns amber. It appears on every
screen, at the bottom or at the top, and always in the middle, whatever is on it. It can hide by itself, always or only
while a window reaches it: touch the edge of the screen and it comes out from under the pointer, spreading to both
sides.

Hover over a player on the bar to play, pause or skip tracks from its window preview. Smooth Glass shows the controls the
player offers to Windows when it can match the app to a single media session. Turn off *Settings → Home panel → Music*
to hide these controls.

**It answers to the touch.** Icons give way when pressed and hop when they open something, until its window is there. Buttons
light up from the point of the click, islands rise to meet the pointer. There is a calm style without the bounces, and
three speeds.

**The pill** in the middle shows what matters now: the music with a live sound wave, a running timer, the next event, a
notification, a volume change, a microphone or camera in use, a login code to copy. Click it and it becomes the home panel:

- player with seeking, timer and focus mode;
- stash: the last things you copied, and files you dropped on the pill, ready to be dragged out again into any program;
- to-do list, notifications, calendar. “Dentist at 3 pm tomorrow” is enough to add an event.

![The pill opens into the home panel](docs/images/pill.gif)

**What you copied** opens with <kbd>Win</kbd>+<kbd>V</kbd>: texts, links, colours, files, and pictures you can actually see.
Type to search, arrows to choose, and <kbd>Enter</kbd> puts it right where you were typing. What you use often can be kept for good.

**A screenshot** flies into the pill and waits there for a few seconds. Drag it straight into a chat or a folder, or point at it for a
closer look and draw on it. If you do nothing, it goes away by itself, and is in the list if you need it later.

**Start and search** open with the Windows key: apps, Steam games, settings, files, sums, a few words with a meaning
of their own (`timer 10`, `yt lo-fi`, `gh rust`), and the web. A right click on an app pins it, runs it as administrator, shows where
its file is, or uninstalls it.

**Alt+Tab** shows live windows. Type to filter, press a number to jump, Delete to close.

**AI plan limits** of all your accounts are one small mark on the bar, a ring for each that empties as the plan is used,
quiet until little is left. A click shows how much of every limit is left, when it starts over, and whether it will last at
this pace. The numbers come from what other programs keep on your computer: [T3 Code](https://github.com/pingdotgg/t3code)
(every account you use in it), the Claude app, Claude Code, Codex, or [any file or address of your own](#limits-from-anywhere).

**Agents.** If you let several of them work in T3 Code, the pill can tell you when one is done, has a question or needs your
permission, and a click opens that thread. Off until you switch it on under *Notifications*.

**Quick settings** hold Wi-Fi, Bluetooth, sound output, a volume for every app, brightness (external monitors too), power
mode, colour picker, night light, and the icons other programs keep in the notification area.

Colours follow the wallpaper. There is a dark and a light theme, keyboard control everywhere, names and values for screen readers,
and no movement when Windows is told to show no animations.

**Languages:** English, Čeština, Deutsch, Español, Français, Italiano, Magyar, Polski, Português, Tiếng Việt, Türkçe, Русский, 日本語,
简体中文, 繁體中文 and 한국어. Smooth Glass follows the display language of Windows (or a Spanish region), or the one you choose under *Settings → General*. A better word
or another language is [a small change](CONTRIBUTING.md#languages).

| Keys | |
|---|---|
| <kbd>Win</kbd> or <kbd>Ctrl</kbd>+<kbd>Esc</kbd> | Start and search |
| <kbd>Win</kbd>+<kbd>1</kbd>…<kbd>9</kbd> | that app on the bar; with <kbd>Shift</kbd> a new window |
| <kbd>Win</kbd>+<kbd>A</kbd> | quick settings |
| <kbd>Win</kbd>+<kbd>N</kbd> | notifications in the home panel |
| <kbd>Win</kbd>+<kbd>Ctrl</kbd>+<kbd>V</kbd> | volume of each app, and where the sound goes |
| <kbd>Win</kbd>+<kbd>B</kbd> | focus the first notification-area icon in quick settings. Use the arrows to choose one and <kbd>Shift</kbd>+<kbd>F10</kbd> or the Menu key to open its menu |
| <kbd>Win</kbd>+<kbd>V</kbd> | what you copied; <kbd>Ctrl</kbd>+<kbd>Enter</kbd> copies it without pasting, <kbd>Ctrl</kbd>+<kbd>P</kbd> keeps it, <kbd>Ctrl</kbd>+<kbd>Tab</kbd> shows only pictures, texts or files |
| <kbd>Alt</kbd>+<kbd>Tab</kbd> | windows |
| middle click on an app | new window by default. Turn on *Settings → Bar → Apps → Middle-click to close an app* to close all its windows instead |
| drag a window's preview | move the window there, also to another screen; <kbd>Esc</kbd> puts it back |
| right click | menu; <kbd>Shift</kbd>+right click on a notification-area icon to pin it, unpin it or end its program |

Each of these can be handed back to Windows in the settings.

Turn on *Settings → Bar → Floating panels* to open Start, search, quick settings and other panels above the bar without moving its icons.
If the bar is at the top, panels open below it. Turn the switch off to let the islands expand again.

To show the bar on the main monitor alone, turn off *Settings → Bar → On every screen*. With a bar on every screen, *Open apps* below it chooses
whether each shows all open apps or only those with a window on that screen.

The bar floats above maximised windows. The button in the left corner puts it away and brings it back; *Settings → Bar → Keep space for
the bar* makes windows end above it instead.

Turn on *Settings → Bar → Islands → Show desktop* for a button in the corner that works like <kbd>Win</kbd>+<kbd>D</kbd>.
Click it to show the desktop and click again to bring your windows back. Drag it along the bar to move it.

To keep a notification-area icon on the bar, open quick settings and choose *Pin icons* beside *In the background*.
You can also use *Settings → Bar → Tray icons*. Pinned icons appear together while their apps are running.
Drag the group to move it. When space runs out, select the count to see the rest in quick settings.

## Your taskbar always comes back

Replacing a part of the system is only acceptable if it can never leave you without one.

- What the taskbar was like is written down **before** it is hidden.
- A second, tiny process waits for the first. When Smooth Glass quits, crashes or is killed, even together with its process tree, that one
  puts the taskbar back. After a crash it also starts Smooth Glass again, unless it had been running for less than a minute.
- No system file is touched, nothing is injected into other programs, no administrator rights are needed.
- If all else fails: `smooth-glass --restore`.

## Getting it

Download `smooth-glass.exe` from the [latest release](https://github.com/smooth-glass/smooth-glass/releases/latest). It is one file:

```
smooth-glass.exe --try        beside the Windows taskbar, no keys taken
smooth-glass.exe              the real thing
smooth-glass.exe --install    copies it to your programs, with a shortcut
```

**The file is not signed.** Windows may warn about it, and antivirus programs may distrust it. Each release has a `SHA256SUMS.txt`
to compare it with, and it is built by GitHub from the code you see here. If you would rather build it yourself, get [Rust](https://rustup.rs) and the
Visual Studio C++ build tools, and run `cargo build --release`; the program is then in `target\release`.

**Do not run it together with Smooth.** Both can be installed, but both replace the same taskbar. Quit one before you start the other.

`--quit` ends it, and `--uninstall` (or *Installed apps* in Windows) removes it, with everything it added elsewhere. Settings, to-dos and the rest live in
`%LOCALAPPDATA%\Smooth Glass`; `config.toml` can be edited by hand. They are only deleted if you say so.

Needs Windows 11 on x64.

**Updates** come from this repository, never from that of Smooth, and Smooth Glass counts its versions on its own. When there is a new version, the pill
says so; a click shows what is new, and *Update now* brings it. If the new version does not start, the old one takes its place again. Nothing is installed
without that click, and *Settings → About* has a switch to stop looking.

## What it costs

More than Smooth. Bending and blurring what is behind the glass takes memory and time on the graphics card that the original does not
need. An earlier build was compared with Smooth 0.6.0: it used two to three times the memory, and the graphics card had more to do. This
version has not been measured again, so there are no figures for it here.

To spend less, set *Settings → Appearance → Background* to the wallpaper or to solid, and leave the two trials off. `--measure` and the diagnostics mode
tell what it costs on your computer; [docs/DESIGN.md](docs/DESIGN.md#what-it-costs) says how.

## Privacy

There is no telemetry and no account. One thing is on from the start, and can be switched off under *Settings → About*: a few times a
day Smooth Glass asks GitHub whether there is a new version. GitHub sees what it sees of every visitor, an address and the name of the program. Everything
else talks to the network only once you switch it on:

| | |
|---|---|
| New versions | nothing about you or your computer, to [GitHub](https://github.com/smooth-glass/smooth-glass/releases) |
| Weather | what you type to find your town, then its coordinates, to [Open-Meteo](https://open-meteo.com) |
| GitHub activity | your public contributions page, once you enter a user name |
| Calendars | the `.ics` addresses you add |
| AI plan limits | the `https://` addresses you add, if any |

Login codes are found by looking at notifications on your computer, stay there, and are never written to the disk unless you
pin one. The clipboard list, pictures included, is a folder on your computer and nothing else. It can be switched off, and
leaves out what password managers mark as private. AI plan limits come from files T3 Code, the Claude app and Codex keep on
your computer and from the status line of Claude Code, which you can connect and disconnect in the settings; Smooth Glass never
signs in anywhere for them. The pictures of people in notifications come from the list of notifications Windows keeps, which
is only read while the home panel, the pill or login codes need it.

## Limits from anywhere

*Settings → AI limits → Something else* takes the path of a JSON file or an `https://` address. Whatever can write this
can put a limit on the bar:

```json
{
  "name": "Budget",
  "windows": [{ "label": "Tokens", "used": 40, "of": 200, "resets_at": "2027-02-01", "minutes": 43200 }]
}
```

`used` is a percentage unless there is an `of`. `resets_at` is a date or Unix seconds, `minutes` is how long the limit runs; both
may be left out. For several accounts, give a list of these, or `{"accounts": [...]}`. The file is read again every few minutes.

## Known limits

- Virtual desktops and Win+Tab stay with Windows.
- Night light has no public interface. Its tile switches it where Windows keeps it in a form Smooth Glass knows, and opens the page of
  Windows otherwise. Search for "Night light" to set its hours and strength.
- Casting has no public interface, so that tile opens the page Windows has for it.
- While a program that runs as administrator is in front, Windows keeps its keys from normal programs, so the Windows key and
  Alt+Tab behave as usual there.
- Some parts have only been tested with made-up data, because the authors of Smooth did not have the hardware:
  battery, laptop brightness, joining a Wi-Fi network.
- Not tried at all: touch screens, input method editors, games in exclusive full screen, ARM64.

## Not tried yet

- The version for this release has passed its automatic tests, but has hardly been used day to day.
- What moves behind the glass and the glass around windows have hardly been tried. An early build of the first could slow down everything else on the
  screen. It has been held back a lot since then, and switches itself off when the graphics driver has to start again, but that is why both are
  off at first.

## The code

| | |
|---|---|
| [`crates/motion`](crates/motion) | springs that can be interrupted at any moment |
| [`crates/shapes`](crates/shapes) | colours, palettes from a wallpaper, rectangles |
| [`crates/compose`](crates/compose) | glass, shadows, text and springs on the Windows compositor |
| [`crates/core`](crates/core) | everything decided without asking Windows; fully unit-tested |
| [`crates/platform`](crates/platform) | windows, sound, media, notifications, network, taskbar |
| [`crates/shell`](crates/shell) | the program |

[docs/DESIGN.md](docs/DESIGN.md) explains how it works and why. [CONTRIBUTING.md](CONTRIBUTING.md) says how to change it.

## Credits and licence

- [fursonek](https://github.com/fursonek) and the contributors of [Smooth](https://github.com/fursonek/smooth), which this is made from.
- [X1nDi](https://github.com/fursonek/smooth/pull/230) for night light with one click.
- [networkchannel](https://github.com/networkchannel/smooth-liquid-glass) for the elastic bounce of the glass.

The program is free software under the [GNU GPL, version 3](LICENSE), as Smooth is. `motion`, `shapes` and `compose` can be used in anything, under
MIT or Apache 2.0. [NOTICE.md](NOTICE.md) says what was changed. Weather data by [Open-Meteo](https://open-meteo.com), CC BY 4.0.

Smooth Glass is an independent project, not affiliated with or endorsed by Microsoft. Windows is a trademark of Microsoft.
