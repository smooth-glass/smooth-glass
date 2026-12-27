# How Smooth Glass works

Most of this was written for [Smooth](https://github.com/fursonek/smooth) by fursonek and its contributors, and still holds. The parts about the glass, about
what moves behind it, about its cost and about the glass around other windows describe what Smooth Glass has changed. The crates keep their
names (`smooth-core` and so on), so that changes of the original can still be merged.

This is the map: what the parts are, which rules hold them together, and the reasons that cannot be read from the code.

## Rules

1. **The taskbar can always be brought back.** Everything that touches it is written so that the program may die on the next line.
2. **Nothing runs when nothing happens.** The program sleeps in `GetMessageW`. There are no frames, no polling for things that can
   announce themselves, and what must be polled (processor load, for example) is polled only while it is on screen.
3. **What moves is moved by the compositor.** The program says where things should end up; Windows' own compositor gets them
   there, on its own thread and at the refresh rate of each screen. A busy program does not make a movement stutter.
4. **What can be decided without Windows is decided in `core`** and has tests.
5. **No guest code in other programs.** No injection, no hooks inside other processes, no changed system files.

## Crates

```
motion   springs; no dependencies            ┐
shapes   colours, palettes, rectangles       ├ MIT or Apache-2.0, usable on their own
compose  glass, text, small moving parts     ┘
core     settings, dates, search, parsers, which button belongs to which window
platform windows, keys, sound, media, network, notifications, taskbar, tray
shell    state, views, input, and the loop that ties them together
```

`compose` knows nothing about the shell, `platform` draws nothing, and `core` has no Windows in it.

## One screen

Each monitor has a pair of windows covering all of it:

- the **showing** window has no redirection bitmap, holds the tree of visuals and lets every click through;
- the **input** window is invisible and has a region cut to the islands and panels, so clicks elsewhere reach whatever is below.

One pair per screen, however many islands there are, is what makes a pill able to grow into a panel without any window being
resized. With *Floating panels* enabled, the same pair draws the panel separately and leaves the islands in place.
Neither window ever takes part in Alt+Tab, Win+Tab or “show desktop”.

Above the painted content come live window pictures from the window manager (`compose/thumbs.rs`).

## Glass

A `Glass` is a picture of what is behind, a tint, a rim, a shadow and content. All of them are tied by expressions to **five numbers in one property
set**: x, y, width, height, corner radius. The springs run on those numbers. The parts cannot drift apart while the shape
changes, because none of them has a size of its own.

The light comes from the upper left and leaves at the lower right (`Palette::light`). The rim takes it in full, and three fainter rings inside
(`BEVEL`) round the edge off. Tiles, knobs and chosen items catch the same light when they are painted (`Ui::pane`).

In the middle the glass shows what Windows blurs behind our window with every frame it draws (`Backdrop::Frost`, `Gfx::frost`): the host
backdrop brush, livelier and with less room for the colour of the letters (`optics::FROST`). Nobody has to take pictures for that and
nothing of ours runs. How far it is blurred is not for us to say, so there is no slider for it then. Nobody can bend it either, and at the outline it is as
soft as in the middle; so the edge is a layer of its own, which is what the next paragraphs and *What moves behind the glass* are about.
If Windows will not do all of it (`Gfx::refused`), it is tried without the tone, and then the glass does without.

Then, and where somebody has switched off *Moving background* or wants to see the wallpaper alone, it shows a picture of what is behind it (`Backdrop::Clear`). A
`Scenery` is that picture twice: sharp at half size, and as the middle of
the glass shows it, blurred as far as the user likes (`Lens`). The blurred one is a sprite that lies still on the screen while the glass moves
over it (`Glass::lens`), so moving costs nothing.

The curved edge bends what is behind it (`shapes::optics`): a superellipse profile and Snell's law, with an index of its own for blue, green and
red, so that lines get coloured seams. It is a little soft at the rim and gets softer all the
way in, through pictures each more blurred than the one before, so it has no seam with the middle. Over what Windows blurs it lets through
more and more of that the further in (`optics::ring`), and what it shows itself has the same tone. How much of
the light the rim mirrors instead of letting it through follows Fresnel; what it mirrors is what stands beside the glass.
Width, index, spread of the colours, softness, how it joins the middle and its shine are a `Cut`, which comes with the `Palette`. The user sets them (`config::GlassEdge`),
and `Cut::USUAL` is what they are otherwise. The frame around windows has one of its own (`look.frame_edge`), and the beads have `Cut::PLAIN`. With `Cut::gradual` the edge gets softer sooner, until it is
blurred just as far as Windows blurs the middle (`WINDOWS`, 30 pixels at any scale) where that begins to show through.

The moving part of a slider, a switch or a choice is a `parts::Bead`. At rest it is solid; held it is a drop of clear glass that swells and
gets longer as it moves. Its picture, with the bent bar in it (`optics::bead`), is worked out once. The compositor does the rest from
three numbers: where the bead is, where a slower one is that follows it, and how firmly it is held. If the compositor does not take the
formulas (`try_beads`), the controls are painted at rest, as in the pictures of `--render`.
The compositor has no effect that displaces a picture and takes no shaders of our own, so the edge is worked out on a thread of its own: once when
the glass lies still, and one after the other at half the size while it opens or is dragged. The picture is tied to the shape of the glass, so one
for a moment ago still fits. The first one is painted before the glass is shown.

Where the picture comes from without the blur of Windows: looks that leave our windows out of a picture of the screen for a frame or two (`win::without`), one at a time. There
are two places to look at (`Gaze`): the open panel with some space around it, and the strip along the whole edge that the bar is in. All islands go
by the strip, so they cannot disagree. Looks come once a second at most while something changes, then less and less often, down to every 2 s; over the bare
desktop they stop altogether. When windows come, go or move, `Overlay::stir` asks for looks again. The pictures stay in memory only.

With the blur of Windows such looks are not needed, and they would hold up the desktop. All that is left to find out is whether light or dark
letters are easier to read. For that it is enough to look at what lies *around* the glass, after something has happened to the windows
(`Overlay::look_beside`), and nothing is hidden for it.

The icons are not in the desktop picture. Without them an edge in front of the desktop was right only near where the panel had opened, as far as the
picture from before that goes (`Shoot`), and lost the icons as soon as Settings were carried further. So once a panel has come to rest there is one plain look at the
screen, with nothing hidden for it (`Overlay::study`, `jobs::learn`). Whatever is not under any glass or window goes into the desktop picture, and what was seen before
the glass came fills in the rest. `live` puts its windows on the same picture. It is looked at again when Settings are let go or windows have moved, while a panel is open.
If anything moves meanwhile the look does not count.

Where `live` has the windows anyway it knows better, and sooner: whenever something changes behind a piece of glass, the middle too, the card draws a few
points of all that is there (`live::Glance`), ten times a second at most, and nobody waits for it. That goes to the interface as `Msg::Glimpse`, and a look
only counts where there is none. It also holds while Settings are dragged.

Something as low as the bar is nearly all edge. Between the upper one and the lower one only a few points would be left for what Windows
blurs, and that is never quite the same: it seems to know only what lies behind the piece itself, while the edge sees what is beside it as well. It
looked like a stripe. So where the middle would be narrower than one edge, the edge has all of the glass (`Cut::whole`): it bends as it did, and
goes on, as blurred as it gets, to where both sides meet. Its picture then has a middle, so the nine-grid brush is not hollow, until the piece grows.

Glass must not appear with the wrong picture and correct itself later. So before a panel opens or grows, `Shoot` takes a picture of its place, and
wherever other glass of ours is in the way (the panel that was open until now, or the bar), it puts in what is known to be behind that.
Before a hidden bar comes back, `Overlay::foresee` does the same for the strip. Only where nothing is known the desktop picture has to do. `Sight`
decides which picture a piece of glass shows. When it turns light or dark, its picture, its edge, its rim and its letters go over together (`SHIFT`), the
letters a little ahead, and then it stays that way for a while (`STAY`). For that the middle waits until the edge is there in the new shade, live
(`live::Ring::dark`) or still (`Curve::ready`), but no longer than `PATIENCE`; until then the edge is asked for in the colours that are coming
(`Surface::coming`). Both are then faded by the compositor, in one go and along one curve. If each had a clock of its own, the middle
would be ahead of the edge, and in something as low as the bar that looks like a stripe.

Glass has no colour of its own unless the user gives it some (`look.shade`). It is light or dark, and its letters the other way round, after what is
behind it (`Lens::suit`, `look.adapt`); the theme decides in between, and it takes a clear difference to change back. So white stays white
instead of being held down to grey for the sake of white letters. A `Palette` therefore belongs to a surface, not to the program.
`Palette::through` holds back only what comes close to the colour of the text. Where a letter would still be below 4.5:1, a shade in the colour of the
place goes around it (`Palette::halo`), only as strong as needed; mostly there is none. Faint letters are written more strongly there. It comes and goes in small steps on the page as it stands (`Palette::toward`), never with
another page that fades in: behind a film that made all letters blink. `Mood` decides when: more shade at once, less after five calm
seconds. Light glass is only for what is light nearly everywhere (`Palette::suits_light`) and stands still: for 0.25 s without anything moving where every
change is seen (`live::Glance`), otherwise for 2.5 s, and also for ten seconds after it was light twice for a moment only. It turns dark at once when that is over: in front of black it is a grey slab. So it stays dark in front of a film. On something nearly white the rim and the tiles are
drawn with a trace of shade, as light would not be seen. The shadow is faint and has a hole where the glass is.

The background can also be the *wallpaper* only, without any looks, or *solid* (also used when Windows is told to show no transparency).

## Movement

`motion` describes springs by angular frequency and damping, and keeps an exact model of each one that runs. When a movement is
interrupted, the model supplies the position and the velocity at that moment and the next spring starts from there. This avoids asking
the compositor, whose answer would be a frame old.

An island that opens into a panel or closes again also gets a push (`Motion::give`, `Glass::give`): its width runs ahead and its
height hangs back for a moment, as something soft does that keeps its volume. Only the numbers of the outline are pushed, so the
picture behind the glass and the text on it are not stretched. The strength and the springs are those of the island in
networkchannel/smooth-liquid-glass.

A slider moves its bead in the compositor at once; what it stands for follows at most 30 times a second (`App::slide`). The blur and
the tint do not go through `restyle` for that but through `Overlay::tune`: the tint is one brush and the edge, the blur is worked
out on another thread, and nothing is painted again.

Measured, because the documentation says otherwise: what the Windows spring animation calls `Period` is `1/ω`, not the time of one
oscillation.

Three things move on layers of their own, so that they never have to know about each other:

- An island sits in a *carrier* (`compose/play.rs`) that takes it over the edge of the screen and back. All islands set out from the pointer: the delay grows
  with the distance to it, and what is close starts smaller and is damped less, so it swings further. That is why the bar looks fullest where the
  pointer is. A carrier that is called back halfway turns around where it is.
- An app icon is two visuals. The outer one glides along the bar and grows under the pointer, by an expression; the inner one is squashed by a click
  and hops.
- The highlight of a button is squeezed, and a round light clipped to the button spreads from the click. It is thrown away afterwards.

To put a moving value somewhere *at once*, start an animation of a millisecond (`glass::put`). Stopping the old one and setting the value looks right
and is wrong now and then: the compositor skips a value it believes to be there already, and does not know where an animation has left it.
For the same reason a spring from a value to the same value is not started at all.

If Windows is set to show no animations, values jump and only short fades remain.

## Painting

A view is a function `fn(&mut Ui)`. It draws itself and, in the same pass, records what it is made of: clickable spots with their action and
accessible name, and things that must move (progress, wave, caret, running text). The record is then used for hit
testing, keyboard focus, hover frames and screen readers. There is no tree of widgets that could disagree with the picture.

Everything that changes has a topic (a bit). A message sets bits, and a surface repaints if it cares about one of them. Long lists are
painted in strips, only near what is visible.

Direct2D draws into composition surfaces, on WARP, Windows' software rasteriser: a page is a few milliseconds, once. On the graphics card
it was no faster, and the driver alone took more memory than the rest of the program. Only the moving glass is
drawn on the card, with a device of its own.
The springs and the blending are done by the compositor on the graphics card either way. The device can be lost at any time, so everything on it can be rebuilt.

Icons are taken straight from the files they are in. The usual way, `IShellItemImageFactory`, leaves every icon it has touched in a list of the shell's, at
256×256 and for as long as the process lives, which made 48 MB for some 230 apps.
A program with no icon in its file is asked for the one its window shows.

## What moves behind the glass

Other windows lie behind the bar and the open panel, so what is there changes all the time. In the middle of the glass Windows sees to that.
The edge has three ways, and takes the cheapest that is right. They go one below the other, and one only leaves when the next is there.

1. **Only light** (`optics::rim`), painted once, for windows that must not be taken, and until there is more.
2. **One picture** (`optics::ring`), worked out once on another thread: where only the desktop is behind the glass, and until it is known what else there is.
   Costs nothing from then on.
3. **Moving pictures**, where other windows are, also those that are in no list of windows, such as menus. `live.rs` takes those that can be seen in an edge one by one with Windows.Graphics.Capture, as textures, puts
   the edge of the desktop together from them, and `compose::lens` blurs and bends that in shaders (the same formulas as `optics.rs`, which a test compares).

Each piece of glass has a swap chain of its own, as large as the glass will be when it has arrived, with nothing in its middle. It is
shown through a nine-grid that is tied to the shape of the glass (`Glass::ring`), like the painted edge. So it goes along with the
glass while that opens, grows or is dragged, without anything having to be drawn for it. It is only drawn when a window
sends something new *in that edge* (`Zone`, by the dirty regions of each picture), or moves there. A film in the middle of the glass or beside it
is none of its business, and after a while of that the window is asked for pictures less often. As nobody knows how far these places can be
trusted, the edge is drawn anyway a second after something was said to have changed elsewhere (`SURE`). A window that does not change sends none at all.

The picture goes on a little beyond the outline (`Pane::over`), for the compositor cuts it out: a soft edge of its own would let the layers
under it shine through as a thin line. Taking windows and not the screen keeps our own glass out of the picture. While somebody drags a window its place is asked for at every
step (`wins::HELD`). Behind a menu that lies on a panel is that panel, which nobody can take, so its edge does not move. Its middle shows that panel, blurred, as long as the menu
lies on it altogether, and otherwise what Windows blurs behind our window (`Glass::lies`).

**It must never be felt anywhere else.** The card also draws the desktop, the pointer and whatever the user is doing. So `pace.rs` allows one
picture on its way at most, a rest after each many times as long as the card took for it, longer still if it was very late, and the lowest
priority. What the card takes is the median of the last five pictures: its clock also runs while it does something else, so a single one says little.
A card that was resting needs a moment for its first picture; that alone does not make the next ones rarer. There are at most
as many pictures as the window sends, up to 60 a second (a fixed 30 fell out of time with films). Where the card cannot keep up, the edge moves in bigger
steps; it does not go away, and the middle is none of its business. Devices are made on the card that drives the screen (`device_for`), for a computer may have two. When the
driver has to be started again, whoever's fault that was, the edges are left alone for ten minutes
and the glass around windows is switched off in the settings (`App::card_lost`). `glass.log` says how it goes, without a word about the windows.

`pace.rs` only knows our own pictures, though, and not what the window manager does on their account. For that there is a fuse (`fuse.rs`). While something
of ours moves, a few pictures of the desktop are timed every second. Under 20 a second three times in a row, or none at all for six seconds, is a crawl: then
the edges rest, for a minute at first and longer each time, and if that was not enough and nobody else keeps the card busy, the glass does without the blur of
Windows as well until it is started again or its looks are changed. A copy on trial (`--try`) ends altogether instead, also when the card itself is full for some seconds, says so in
`glass.log` and in a window, and is put to an end from outside its interface if that no longer answers.
While the screens are off or locked nothing is timed and no edge moves, and when the screens change what was seen before is forgotten.

Without the blur of Windows the glass goes on with a look now and then (`jobs::behind`). For a look the whole
desktop is put together anew, twice, so there are long pauses between looks, twelve times as long as the last one took and a second at least.

A window that cannot be taken, or that never sends a picture, is left alone for five seconds, and each time for twice as long; until then the edge has only its
light in front of it. That goes for this part of the edge alone (`Lens::blank`): beside such a window it bends what is there as ever. The round corners of windows are clear in their pictures, so windows are laid over each
other in a shader (`Lens::lay`) and not copied.

The still edge (`Glass::bend`) is a nine-grid: while a pill grows into a panel its edge keeps its width. Stretched with the glass it
would cover two thirds of it at first.

The compositor softens the outline of every picture in the glass on its own, and where a pixel is half covered each lets half of the
one below through. So only one picture may reach the outline: the edge, or the moving pictures, under which the edge is put out of sight.
What lies below ends 1.5 pixels earlier (`Glass::inner`). Otherwise round corners get a row of pixels in the colours of an earlier moment.

## What it costs

`diag.rs` reads the counters the Task Manager reads: each card, processor and memory, for Smooth Glass, for the window manager and for all
others together, never by name. With *Diagnostics* on (`general.diagnose`) `diagnostics.log` gets them every ten seconds, with the time the
card took for each part of the glass (`Pace::mark`). `--measure name seconds [panel]` moves a window of its own about, always in
the same way, and adds one reading to `measure.log`, whatever copy is running: so two versions can be compared. Give the measuring copy
another file name, for Windows keeps processor and memory by the name of the program.

## Glass around other windows

`frame.rs` lays a window of our own around the one in use (`look.frame`, off unless wanted). Clicks go through it and the other program is
never touched. It has a thread of its own that sleeps until Windows reports something, and draws with `Lens::ring`, like the edges of our
panels, but with a cut of its own (`look.frame_edge`), which ends right over the border of the window.

What the other window covers cannot be seen on the screen, so what is behind the glass is put together (`live::put_together`): the desktop,
and on it the windows below, each taken by `live::Shot`. A film goes on in the frame, and in front of windows that stand still nothing is
drawn. While the window is dragged all windows below on that screen are taken, five at most, so that the frame has not to wait for them.
Of the desktop there is the wallpaper; its icons come from one look at the screen when the window has come to rest, at most every five
seconds, on another thread. The frame is moved first and drawn after that. When several pictures in a row come late it hides until the
window is let go. Switched on from our own settings it goes around the uppermost window of another program. Like everything that moves it
is timed by `pace` and tells `fuse`. `frame.log` has numbers of each move and of films behind the frame, and nothing about which windows.

## The loop

```
wait → window procedures write events into a queue → events and messages from
threads change the state and set topics → repaint what cares → publish names
for screen readers → wait
```

A window procedure only writes down what happened. Nothing re-enters the program halfway through a change, which is what makes one
mutable `App` possible without locks.

Four things learned the hard way:

- wait in `GetMessageW` with a timer, not in `MsgWaitForMultipleObjects`: the compositor sends out changes from inside `GetMessageW`;
- `GetMessageW` handles *sent* messages without returning, so an event written down there is followed by a posted one;
- the dispatcher queue controller must live as long as its thread;
- do not touch the compositor in a tick that changes nothing, because every touch makes it draw a frame.

Slow work (files, network, icons, sound, media) lives on other threads and answers with messages.

## Keys

The low-level keyboard hook has a thread to itself and only runs a small state machine (`platform/keys.rs`, tested key by key). If the hook did
not return within the time Windows allows, it would be removed without notice, so nothing else may happen there. The machine also compares
its idea of the held keys with the real one, since key releases disappear behind the lock screen and administrator prompts. And a release always
goes where its press went: if Windows saw Ctrl go down and not come up, it would stay down for every program.

Windows opens its own Start when Win is released and no other key came in between, so a key without a meaning is slipped in. While some games
run, even minimised, Windows takes no keys from other programs. That is tried out at every press of Win. If it fails, Windows never hears
that Win is down, and what it would have done with Win+E and the like is done by the shell (`Key::Native`). In a game only Win on its own and Alt+Tab
are taken, everything else stays with Windows.

Not everything that changes the volume is a key. A gesture on the touchpad goes straight to Explorer, which shows its bubble. When that window
appears and the volume changes at the same moment, the window is hidden and the pill speaks instead (`core/bubble.rs`). One without the other is
somebody else's business: a program that sets the volume by itself, or the brightness, which has the same window.

## Handing on the keyboard

Start needs the keyboard, so its window is the one in front when something is launched from it. Windows lets a program we start take over from there,
but takes that right back at the next key, and the release of Enter is one. A browser that is running already never had it. The new window would then
lie on top without the keyboard. So whoever starts something says so (`App::expect`), and the first window that is new, or that flashes because it may
not come forward, is brought to the front by us. If the keyboard has moved on in the meantime, nothing happens. If no window comes, the keyboard
goes back to where it was before Start.

## What was copied

`core/stash.rs` keeps the list, `shell/clips.rs` does everything with it. Pictures are saved the way they were copied, each in a folder
of its own, so that the file can have a name that says something wherever it is dragged to. The folder is named after the
picture, so the same one is never there twice. There is room for 60 pictures and 150 other things; what is kept for good does not count.

Pasting is a short wait rather than an action. The thing goes on the clipboard, the window from before gets the keyboard back, and Ctrl+V is only
pressed once that window has had it for a moment and *every key is up*. An Enter still held down would repeat in the other window, and in a chat that
sends the message. If the window does not come, or runs as administrator, it stays with copying, and the pill says so.

A picture counts as a screenshot if it comes from a program that takes them, or right after the keys for one. It then flies from
the pointer to its place in the pill. While the editor of the Snipping Tool is in front, each stroke copies the picture again;
only the last version is worth keeping, so it replaces the one before.

Windows runs a drag in a loop of its own until the button is let go. That loop has a thread for itself (`shell/take.rs`), which borrows the state of the
mouse from ours, or the bar would stand still for as long. Only copying is offered, so no program can take the file out of the list.
The picture on the pointer is ours: Windows draws one only over programs that ask for it, and none on the way there. It leans back from the way it
goes, and a screenshot that nobody took flies back into the pill.

## Taskbar

1. `hide` writes the current state of the taskbar to `taskbar.txt`, then sets it to hide itself and hides its windows. While the file
   exists there is something to put back.
2. The guard process waits for the main one to end, for whatever reason, and puts it back. It is started by an intermediate process that ends at once,
   so it does not belong to the process tree of the main one and “End process tree” does not reach it.
   If Explorer is down at that moment, the guard keeps trying for ten minutes.
3. If both die, the next start (or `smooth-glass --restore`) finds the file.
4. If Explorer restarts, it broadcasts `TaskbarCreated`. The new taskbar is hidden again.

Whoever asks Explorer for something waits for its answer. That is what the thread `taskbar` is for: the interface only ever leaves a
request there and goes on, even if Explorer never answers. On the way out it waits two seconds, and leaves the rest to the guard.

Each data folder has one instance (`guard::alone`). A second one of the same build only opens the settings of the first. One of another build
(`win::other`) asks the first to quit, waits until it has saved and ended, and takes its place. It never ends it by force.
The bar floats above the windows. With *Keep space for the bar* it reserves its strip as an ordinary app bar instead, so maximised
windows end above it. A bar that hides by itself reserves nothing. The button in the left corner puts the bar of that screen away until
it is pressed again (`Side::Corner`); the edge of the screen does not bring it back, because then it would be in the way again.
When our tray host forwards an app bar message to Explorer, it re-allocates the shared `APPBARDATA` block for Explorer's process and
copies Explorer's updated rectangle back, so in-process, elevated, and third-party app bars work without spawning helper processes.

## Hiding

What a screen shows of the bar is one of four things (`Side` in `shell/overlay.rs`): all of it, only the pill, only a panel in the middle
of the screen, or nothing. A pure function decides, from whether the bar is unwanted there (a full-screen window, the setting, a window that
reaches it), whether the pointer called it back, whether something of it is open, and whether the pill has something to say.

- The islands are one row in the middle of the screen. A pill that comes out alone takes the middle itself, and slides to its place in the row
  if the rest of the bar follows.
- With nothing to show, the window is hidden too, so the system can hand the screen to a video or a game directly.
- The input window keeps a thread of two pixels along the edge. Touching it lights up the place at once, and 30 ms later the bar comes out
  from there. It leaves once the pointer is 80 units away.
- What is full screen has the edge to itself, without the thread. A video has buttons down there, and in many games the pointer wanders about
  unseen while the mouse turns the view.
- The space between an island and the edge belongs to the island. The pointer that called the bar is right there, so it already points at something,
  and the edge is easy to hit.
- To notice windows that come close, Smooth Glass listens to the end of every move, and to changes of place only from the thread of the window in
  front: listened to globally, they are reported for everything that moves, the pointer included. A look every two seconds catches the rest.

## Moving windows

A preview dragged out of the bar becomes a card of its own (`Overlay::haul`). It follows the pointer without a spring, on every
screen it touches, so between two screens each shows its part. The outline is where the window will go; no outline means that
letting go changes nothing: over the bar, over the place the preview came from, or on the same screen for a maximised window.

`wins::landing` works that out from the window as it is now, and `wins::move_to` does it. An ordinary window keeps its size,
corrected for the scale of the other screen, and its invisible edges do not count. A maximised one has to be restored first:
Windows keeps it on its screen otherwise. Everything is posted, never sent, so a program that hangs cannot take the bar with it.

The live picture is moved, not registered again, or it would blink with every step of the mouse.

## Notification-area icons

Programs send their icons to the window of class `Shell_TrayWnd`. Smooth Glass has one of the same name in front of Explorer's, reads each request, and
passes it on unchanged, so Explorer stays up to date and takes over without a gap when Smooth Glass ends. The layout of those requests is
not documented by Microsoft; the notes of the [ManagedShell](https://github.com/cairoshell/ManagedShell) project (Apache-2.0) were the source.
The parser accepts any bytes without panicking.

## Limits and faces

Plan limits are read, never asked for. `core/usage.rs` turns each source into the same accounts: the files T3 Code refreshes in
`~/.t3/caches` (only the limits; the rest of those files is left alone), the sessions Codex writes down, what Claude Code hands to its status
line, the history the Claude app keeps of its percentages (without when they start over; that is taken from another reading if one knows), and files or addresses in a format of our own. The same account from two sources is one account, with the newer numbers. An
account T3 Code has not refreshed for a day longer than the others is a leftover and is not shown. Numbers, bars and rings say what is left, unless the settings ask for what is used.

The agents of T3 Code come from its database, `userdata/statev2.sqlite`. It is opened read-only and only for the length of one query (3 ms on a
database of 1.2 GB), because T3 Code replaces the file when it tidies up, and only after its write-ahead log has changed. The query asks for
titles and states, never for messages. `core/agents.rs` decides what they mean, by the rules T3 Code applies itself. A database this does not
understand is the same as none.

Windows gives other programs the words of a notification but not its picture. That is in the original text, which Windows keeps in
`wpndatabase.db`; it is opened read-only, with the SQLite that comes with Windows, and only when there is a new notification. That there is one shows in the size and
the time of that file and its write-ahead log: asking Windows for the list takes several calls into another process for every notification in it, which with
50 of them was all the work an idle Smooth Glass did (`core/looks.rs`). If reading ever stops working, the icon of the app
is shown instead.

The same text can say where a click leads. An address that anybody can open is opened; what only the sender understands is not guessed at, and the app
comes forward instead. A message never puts a window away, as a click on the icon does.

## Uninstalling

Windows has a list of apps and a list of uninstallers, and nothing that ties one to the other. `core/removal.rs` does, by the name without its
version, the program the entry shows as its icon, and the folder. A folder that holds several entries proves nothing, and two entries that fit equally
well are none. Then, and for everything without an entry, the menu leads to *Installed apps* in the settings of Windows.

Packages are removed by Windows directly, games by Steam, and the rest by their own uninstaller. Quite a few of those ask nothing, so Smooth Glass does, and
names what the entry says: “Git”, not the “Git Bash” that was clicked. As uninstallers copy themselves elsewhere and end at once, the end of the
process means nothing. An app counts as gone when its entry is, and only then do its pins go.

## Updating

`shell/update.rs` does it, `core/release.rs` reads what GitHub says. Smooth Glass looks for a new version 40 seconds after it starts and every six hours, and tells about each
version once. It never installs anything by itself.

A release counts if it is neither a draft nor a preview, its number is higher, and it has a file `smooth-glass.exe` in this repository with a
SHA-256 sum. The sum is the one GitHub works out for every uploaded file, and nothing is run before it matches. It guards against a broken download, not
against somebody who can publish releases here; that would take a signature.

A running program cannot be overwritten, but it can be renamed. So:

1. The download goes next to the program as `smooth-glass.new.exe`, and has to answer `--version` with `Smooth Glass x.y.z`, the version it was announced as.
   A file for another processor, or one that a virus scanner took away, fails here, while nothing has changed yet.
2. The program is renamed to `smooth-glass.old.exe`, the new one to `smooth-glass.exe`.
3. `smooth-glass.old.exe --handover` waits for the running copy to end, starts the new one and watches it for 20 seconds. If it ends badly or has no
   windows by then, the names are changed back, the old version starts, and says what happened.
4. The new copy deletes `smooth-glass.old.exe` once that is over.

So two things have to stay as they are, because older versions rely on them: the name of the file in a release, and the answer to `--version`.

GitHub answers “not found” for a repository that is not public. In that case Smooth Glass asks `gh`, GitHub's own command line tool, if it is installed;
it signs in by itself, and Smooth Glass never sees a token.

## Files

In `%LOCALAPPDATA%\Smooth Glass` (or the folder in `SMOOTH_GLASS_HOME`):

| | |
|---|---|
| `config.toml` | settings; a wrong value falls back alone, an unreadable file is kept as `config.broken.toml` |
| `todos.json`, `events.json`, `stash.json`, `screen.json` | your data |
| `stash` | the pictures that were copied |
| `taskbar.txt` | there only while the taskbar is hidden |
| `timer.json` | there only during an update: the timer that was running |
| `update.json` | which version ran last, and which one you have been told about |
| `claude.json` | the last plan limits Claude Code reported |
| `crash.txt` | the last panic, if there was one; it is not sent anywhere |

Every file is written next to the old one and then swapped in, so a power cut leaves either the old or the new version.

## Trying things

- `smooth-glass --try` starts beside the taskbar and takes no keys.
- `smooth-glass --render <view> out.png [light] [pl|ru] [scale=1.5] [wall=picture.jpg]` paints one view with made-up data and no window: `bar`, `home`,
  `month`, `notes`, `start`, `search`, `clips`, `clips-pictures`, `shot`, `quick`, `wifi`, `sound`, `weather`, `switcher`, `settings-look`, `widget-ai`, `pill-timer`, `update`, `updating`…
- `smooth-glass --render layers <folder> <view>…` takes views apart: the content without the glass, icons on their own, and `layers.json` with where it all goes.
  Views can have a value there, such as `pill-volume:0.4` or `search:timer 10`.
- `SMOOTH_GLASS_HOME` is the data folder. Two copies with different folders can run at once.
- `SMOOTH_GLASS_SCREEN=1` uses that monitor only, counted from 0; `1,2` uses both. `SMOOTH_GLASS_TEST=1` is for automatic checks: the program takes neither the focus nor the clipboard.
- `cargo run -p smooth-platform --example probe -- <part>` prints what the platform layer sees.

## Left out on purpose

- An assistant to chat with: not before 1.0. It needs keys, a renderer for answers, and a good reason to be in a shell.
- Updates that install themselves: a shell should not restart in the middle of something.
- Replacing Win+Tab and virtual desktops: Windows has no public interface for them.
