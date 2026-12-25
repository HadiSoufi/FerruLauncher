# FerruLauncher

A Windows app launcher: tap the Windows key, type, and get installed apps plus
Everything (voidtools) file results. Rust, egui 0.38 on winit, painted by the
processor (or the graphics card, as a setting), `windows` crate for Win32.

## Layout

- `src/main.rs`: arguments, single instance (mutex `Local\FerruLauncher.SingleInstance`,
  toggle event `Local\FerruLauncher.Toggle`).
- `src/event_loop.rs`: creates the window and runs it: input from winit to egui, then a
  frame, at most one for each time Windows composes the desktop (`DwmFlush`). While the
  launcher is hidden only `LauncherApp::logic` runs. The window appears once its first
  frame is painted. `src/painter.rs`: paints egui's triangles in memory by the rules of
  its OpenGL painter. `src/layered.rs`: hands Windows the picture and the window's size
  together (UpdateLayeredWindow).
- `src/gpu.rs`: draws the frames through Vulkan instead (wgpu, egui-wgpu) while the
  Hardware acceleration setting (`behaviour.hardware_acceleration`, off by default) is on.
  `event_loop` switches between the two before a frame, without a restart: `painter` keeps
  every texture in both modes, and the window is drawn into instead of handed pictures
  (`window::show_drawing`, `show_pictures`) and clipped to its shapes (a window region). If
  Vulkan does not start, has no see-through windows (which not every driver offers), or
  reports an error later, the processor draws and the setting says so.
- `src/hotkey.rs`: the launch shortcut (`hotkeys.launch_with` in the config). A modifier
  tapped on its own (Win by default) is caught by a low-level keyboard hook, a
  combination is registered with RegisterHotKey, and settings shows when Windows refuses
  it. The same hook records a new shortcut for the settings page, swallowing the key so
  nothing acts on it. With "Suppress Start menu" (a Win tap only) the hook holds each
  Win press back from Windows until another key joins it, then sends Windows the press
  and that key; Win+L locks through LockWorkStation, since Windows ignores a sent Win+L.
  Without it, a tap's release is masked with an unassigned key, which Windows sometimes
  ignored (Search opened while the key was tapped quickly). The hook is put back every
  two seconds: Windows removes a low-level hook, silently, when a call to it returns too
  late. `src/shortcut.rs`: shortcut names ("Win", "Ctrl+Shift+K") and the
  recorder. Configs from before it (`tap_windows_key`, `alt_space`) load as Win.
- `src/file_search.rs`: file search on a worker thread, through Everything when the
  Everything setting is on and it answers, and through Windows Search otherwise (the
  reason Everything was skipped shows under the setting). `FileSearch::search` hands out
  the id its outcomes carry. A search through Everything is several queries, quickest
  first, and what each finds is sent on at once (`more_to_come`); a newer search ends it
  between queries. The results keep the previous text's files until the last outcome.
  When more files match than are read, the sort order decides which are read; sorted by
  name, date or size, only the folder, name and path queries run. Relevance and type read
  the best matches (`SortOrder::reads_best_matches`).
  `src/everything.rs`: Everything SDK3 through `Everything3_x64.dll`: names starting with
  the query, folders and then files with the query anywhere in names, then either files opened before (when there were
  more names than are read) or, once typing pauses, every word anywhere in the path.
  `src/windows_search.rs`: the Windows Search index (SystemIndex) through OLE DB, on a
  thread of its own: words matched as word starts in names (CONTAINS), separately in
  folder paths, and a typed path ("D:\Projects\la") searched inside that folder.
- `src/shell.rs`, `src/icons.rs`: the Applications folder (`shell:AppsFolder`), icons,
  launching. Three threads fetch the icons the last frame lacked, top row first; one no
  longer drawn is not fetched. An app's location, shown under its name, is its
  shortcut's target (System.Link.TargetParsingPath) or a Store app's package folder
  (System.AppUserModel.PackageInstallPath); every app here has one of the two.
- `src/steam.rs`: installed Steam games from `libraryfolders.vdf` and the
  `appmanifest_<id>.acf` files; launched with `steam://rungameid/<id>`. Listed only while
  the Steam setting is on.
- `src/ranking.rs`: name scoring against a `Query` (the typed text with its lowercase
  words worked out once); a file whose path holds every word but whose name does not
  ranks below every name match. `src/ui/search.rs`: a search box's state (`Search`, one
  for the main box and one for the Pinned page's) and the results it ranks: matching pins
  first, then apps, Steam games and files. `src/config.rs`:
  `%APPDATA%\FerruLauncher\config.toml` and `history.json`.
- `src/window.rs`: DWM settings, tool-window styles, placement, focus,
  reading the screen behind the window. `src/ui/`: the egui views; `ui/theme.rs` picks
  the tint opacity.
- `src/glass.rs`: the blurred glass, drawn by a second window ("FerruLauncherGlass") kept just
  below the launcher's window, through Windows.UI.Composition's host backdrop brush.
  Composition visuals draw above a window's own pixels, so the glass cannot live in the
  egui window itself.
- `src/dismiss.rs`: hides the launcher on a click outside it (low-level mouse hook) or
  when another window comes to the front (WinEvent hook), on its own thread, with hooks
  installed only while shown. It does not depend on the launcher ever having had focus.
- `src/event_log.rs`: `events.log` in the data folder, a line per show, hide (with the
  reason), focus outcome, Windows-key press and release (tap or not, and why), the window
  in front for a second after showing and after hiding, and a system key passed on
  without focus. Read it when the launcher misbehaves.
- `src/test_control.rs`: test mode's control channel (see Running and testing).
  `src/step_times.rs`: when each named step ended since the last test command, for
  `tools/bench.py`.
- `src/ui/widgets.rs`: controls the views share (the page and its header, buttons, the
  toggle, the segmented pill, the slider, the highlight with its accent bar, frameless
  fields, and `scroll_area`, which puts the scroll bar in the margin beside the contents,
  along the straight part of the shape's side; its look is `theme::scroll_bar`). `src/ui/test_mode.rs`: test mode's commands, settling and state.
- `src/ui/settings_view.rs`: pages down the left, each page's settings in cards of rows
  (name, description, control on the right). The page is a fixed height so switching
  pages does not resize the window; Ctrl+Tab moves between pages. A row lays its text
  out at the width its control took last frame, and discards a frame in which that width
  changed. Sub-settings, which apply only while the setting above them is on (the
  colours while Windows colours is off, the opacity while the background is Acrylic, and
  so on), are indented under it beside a thin bar and fold away when it is off
  (`Rows::sub_settings`). Dividers separate only a setting, with its sub-settings, from
  the next.
  The Pinned page's search gives the main search's results in the same rows
  (`search_view::result_list`), with its own file search id; a click or Enter pins or
  unpins. A dragged pin lifts into a tile that follows the pointer while the others slide
  aside, saved as the order changes. The Search page groups Everything Search and Steam
  Library under Integrations.
- Sort order (`config::SortOrder`: relevance, name, date modified, type, size): `search.sort_by`
  is what each showing starts with; the button in the search box, shown while there is
  text, and Ctrl+S change `Search::sort` until the launcher hides. Under the pins, the
  orders other than relevance sort inside three parts (`ListPart`): apps, files with the
  query in their names, and loose matches (only the path matches, or letters spread over
  an app's name). Rows show the date, extension or size they are sorted by.
  `src/windows_text.rs`: dates, sizes and name order as Windows writes and sorts them.
- Results: every match, `search.rows_shown` rows at a time in a scrolling list (only the
  rows in view are laid out); the list scrolls to the selected row when the selection
  moves. Past the first two files of one name, its other copies go to the end.
- `src/ui/motion.rs`: values that ease to a new target instead of jumping (heights,
  highlights, hovers, switches, the view rising into place as it appears), kept in egui's
  memory under ids. They jump when Windows' "Animation effects" setting is off (read at
  each showing). While anything moves, the window does not get shorter (it grows at once
  and shrinks once nothing moves).
- `src/answers.rs`: answers from the provider chosen on the Answers page (`Source`:
  provider, model, custom server address): Anthropic through its Rust SDK (default model
  Claude Haiku 5.5), and OpenAI, Gemini, OpenRouter and custom servers through one
  OpenAI-compatible chat completions client (reqwest, server-sent events). The default
  models were the cheapest current ones in OpenRouter's public model list. Streamed
  on a worker thread with its own tokio runtime; a new request or `stop` aborts the one in
  progress. `looks_like_question` decides what is asked by itself (after a 450 ms pause
  in typing); the Ask AI hotkey (`answers.ask_with`, Tab by default, recorded from the
  launcher's own key events by `ui/ask_key.rs`) asks about any query, and Tab still moves
  between pinned tiles when the query is empty. The card goes where `answers.position` says: above the search box,
  below it, at the top of the results panel, or below the panel. The room above the
  search box is kept whatever the answer settings are (the window is placed that much
  higher), so neither the box nor the window moves when they change; moving the window
  and resizing it reach the screen a frame apart, which cut the settings page off for a
  frame. The arrow keys reach the
  card as well, before the results when it is drawn above them and after them when below;
  the shape holding the highlight (`ActiveShape`: the search box while typing, the
  results panel once the arrow keys or the pointer move into it, or the card) gets the
  accent outline. Enter on the card, or clicking it, opens
  `ui/chat_view.rs`, a chat that starts from its question and answer and sends the whole
  conversation with each reply; it is kept when the launcher hides and resumed when the
  same answer is clicked again.
- `docs/`: the README's screenshots, taken with `drive.py` over a made-up wallpaper with
  sample files. The repository is public, so none may show anyone's own files or games.
- `src/api_key.rs`: an API key per provider, in Windows Credential Manager as
  "FerruLauncher/<provider> API key", entered on the settings page. Without one, Anthropic uses
  the SDK's own search (ANTHROPIC_API_KEY, then an `ant auth login` profile) and the
  others their environment variable (OPENAI_API_KEY, GEMINI_API_KEY, OPENROUTER_API_KEY);
  a custom server may need none.

## Facts

- The launcher draws without the graphics card by default because its OpenGL frames (eframe's glow
  backend, before) waited behind any program that keeps the card busy: with the card at
  100%, frames came 70 to 190 ms apart although each took 0.2 ms to work out. A higher
  graphics priority for the process changed nothing. Windows still composes the desktop
  250 times a second then, and shows a picture handed over from memory 6.6 ms later
  (median). With the card full, the search box was on screen 148 ms after a show command
  and is now after 43 ms; the highlight moved 340 ms after an arrow key and now 60 ms.
  Hardware acceleration was measured later, below. eframe also ran a hidden window only every 100 ms, which delayed opening.
- Ways of drawing compared in turn, five rounds, with the card full (search box on screen
  after a show command, then the highlight moving after an arrow key): processor 43 and
  57 ms, Vulkan 129 and 157, OpenGL 204 and 159, Direct3D 12 424 for the arrow key (it
  showed the previous picture at opening). Working a frame out took the processor under
  1 ms with Vulkan; the rest is waiting for the card. Vulkan needs two frames queued
  (`desired_maximum_frame_latency`): with one, the arrow key took 337 ms. Mailbox opened
  sooner than Immediate (214 ms). With the card idle (two rounds): processor 37 and 47 ms,
  Vulkan 47 and 45.
- Changing WS_EX_LAYERED on a window that is showing drops it behind the other windows, so
  `window::restart_layering` puts it back on top.
- NVIDIA's driver may show Vulkan frames through Direct3D (its "Vulkan/OpenGL present
  method" setting, on auto by default). It decides at the first frame, which then takes it
  half a second, and its choice can change from one day to the next. In a window that was
  not layered it then offered only opaque windows (the next resize failed), and the window
  never showed an UpdateLayeredWindow picture again, though the call succeeded: the launcher
  stayed black. A layered window (SetLayeredWindowAttributes at full opacity) kept its
  see-through pixels and could be handed back. So the window stays layered in both modes,
  and `GpuPicture::try_out` presents an empty frame while the launcher is still hidden.
  With Fifo presentation the driver did not go through Direct3D, but the search box was on
  screen after 65 ms instead of 33.
- Clicks go through a layered window's clear pixels to whatever is behind, so every shape
  has at least an alpha of 1 (`LauncherApp::glass_shape`). The glass window
  lets all clicks through (WS_EX_TRANSPARENT, which needs WS_EX_LAYERED).
- Everything answers one query at a time, whichever connection it comes from, and finishes
  a query even after its connection is shut down: a name query sent during a path query
  waited 1.3 s for it. With millions of files indexed, a name query takes 25 to 100 ms and
  a path query 0.25 s, or up to 4 s for two letters sorted by run count and then date.
  Everything keeps files sorted by single properties only; two sorts make it sort every
  match. It answers a repeated query from memory in 1 ms, so time each query once.
- The Shell takes about 40 ms to make an app's 256 px icon the first time in a process, and
  4 ms after that; scaling it here takes 0.5 ms.
- Asking Everything for sizes and dates, or sorting by name or size, takes no longer than
  sorting by date. Windows Search takes no longer with ORDER BY than without. Everything
  lists all folders before all files when sorting up and after them when sorting down (its
  folders-first setting only chooses which), so with more matches than are read a query for
  both gives files alone or folders alone: `Query::Folders` (15 ms) and `Query::InName`
  read them apart.
- Names are sorted by LCMapStringEx sort keys (`windows_text::name_sort_key`), which are
  plain bytes: Rust's sort may panic on a comparison that is not consistent.
- Memory settles near 100 MB (working set), 40 MB of it over the first hundred icons. It
  does not grow with repeated searches or showings.
- `vendor/everything-sdk3/Everything3_x64.dll` was copied from the
  EverythingCmdPal3 extension package. It should be replaced by the DLL from the
  official SDK at voidtools.com. `build.rs` copies it next to the exe. The SDK is under
  the MIT licence, whose text (`LICENSE` beside the DLL) goes with every copy.
- Everything SDK3: `Everything3_ConnectW(NULL)` reaches the running instance;
  `"1.5a"` does not. Requesting any property drops the default ones, so Name and
  Full Path are requested explicitly.
- winit re-applies its window styles when the window is shown. `window.rs`'s frameless
  filter (a subclass ahead of winit) filters `WM_STYLECHANGING` so the caption buttons and
  the Alt+Tab entry stay off.
- Any frame Windows paints for the window is the classic one, drawn by DefWindowProc. The
  frameless filter keeps every frame message from DefWindowProc's
  painting: frame paints and the undocumented caption and frame draw requests
  (0xAE, 0xAF) are dropped, WM_NCACTIVATE passes on with lparam -1 (no repaint), and the
  hit test always answers the content area.
- A window in front without keyboard focus gets every key as a system key, and
  DefWindowProc answers each system character typed without Alt with the default beep:
  a chime sounded on every keystroke at times. `take_focus` sets focus while the
  input queues are attached, focus is given after each focus attempt, and the frameless
  filter passes a system key without Alt on as a plain key and gives focus, logging it.
  Test mode never has focus, so it cannot show this.
- A classic gradient title bar (accent colour, 22px, with the window's name, no icon or buttons)
  appeared inside the real window: for about a frame at opening,
  for as long as Windows refused it focus, and when the pointer moved over the top of the
  window while it was not in front. It was DefWindowProc's frame painting, though the
  window had no caption style and the hit test answered the content area everywhere.
  The frameless filter's dropped frame messages ended it; the real window gets only frame
  paints and activation changes in those moments, so one of those two drew it. The test
  copy never showed it, with any of those messages sent to it, so it cannot check this.
  That was before the window was layered; Windows paints nothing into such a window.
- The shapes are drawn `ui::EDGE_MARGIN` points inside the window on every side: egui's
  anti-aliased edges reach past the shape, and the window edge would cut them off.
- Pressing the Windows key brings an Explorer window to the front at once, before the
  release, so every show logs explorer.exe as the window in front. `dismiss` ignores
  foreground changes while a Windows key is down; otherwise the press hid the launcher and
  the release (a tap) showed it again.
- While the window in front belongs to a program signed up for raw keyboard input, Windows
  opens Start 100 to 650 ms after a Win tap that a low-level hook swallowed, and opens it
  again after Escape closes it. winit signs every program up, so the launcher took itself
  off at startup (`window::stop_raw_keyboard_input`). A bare swallowing hook, or one with
  a window that takes focus, never opened Start; adding raw keyboard input opened it in
  every mash.
- Icons come from each icon's largest image (256 px when it has one), scaled by the
  launcher to the pixel width they are drawn and drawn on whole pixels
  (`icons::icon_square`). Asked for more than an icon's largest image (a generic file
  icon at 64 or 256), the Shell centres the smaller image in a square with a faint frame
  along every edge, which showed as a dark box; `shell::is_framed_smaller_image` spots
  that, and the next smaller size is asked for (48, 32, 24, 16).
- The Shell's icon list has to be set up (`FileIconInit`, exported by number only) before
  several threads ask for icons. Without it the first icons came back too small or as
  Windows' blank page or generic program icon, and stayed so until a restart: over 30
  fresh starts, a pinned batch file's tile was the smaller image or a blank page in
  13, and its settings row a blank page in 1. With it, none were, at the same speed.
  Loading one icon at a time was also right, but took 1.7 times as long.
- When a Win tap leaks through to Windows, Search (SearchHost.exe) is in front and refuses
  the launcher focus every time.
- The window is shown with the pointer standing still under it, so hovering a row
  only selects it after the mouse moves.
- Windhawk's "Translucent Windows" mod, when it runs for every process, puts
  an acrylic accent blur (colour `3A232323`) on new windows that have a caption and a
  system menu, and rewrites their DWM backdrop settings. It showed as a grey film filling
  the window's rectangle.
  It also extends the DWM frame over the whole window. `window::turn_off_dwm_frame`
  turns the accent off and resets the frame after the frameless filter has removed the
  caption and system menu, which makes the mod treat the window as ineligible. A plain test
  window with WS_EX_NOACTIVATE never gets the effect, so a control window must copy the
  launcher's styles.
- Windows Search: a query takes about 0.1 s, from the first one. A query without a CONTAINS
  term reads the whole index (LIKE '%x%' took up to 4 minutes, SCOPE='file:' alone over
  6). A query that gets stuck holds up the search service for every program, PowerShell's
  ADO queries included, for minutes, so a run straight after a stuck one is slow too:
  check the service with a control query first. Queries run from the multithreaded
  apartment, as Flow Launcher's Explorer plugin does; from a single-threaded worker one
  never returned.
- Steam: `HKCU\Software\Valve\Steam\SteamPath` uses forward slashes, which
  `SHCreateItemFromParsingName` rejects. A game's icon is its executable's
  (`steam::game_executable`: named like the install folder or game, up to three folders
  down, or the only non-helper one at the top). Steam's own small icon, the `<sha1>.jpg`
  at the top of `appcache\librarycache\<id>\`, is 32x32 and is used only when there is
  none; its shortcut icons in `steam\games\<hash>.ico` were 32x32 too in the game checked. Its app
  cache is now `appcache\appinfo\appinfo_XX.vdf` shards in a binary format with
  shared key tables, not read. Steam's Start menu entries are `.url` files, which
  the Applications list drops; Everything finds them, and the results drop those whose
  name matches a listed game. App 228980 is Steam's redistributable installers.
- The glass window draws the blur and the tint, both in one container clipped to the
  shape, so they share one anti-aliased edge; egui draws only the outline and content
  over it (it still draws the tint itself with the Solid backdrop, or without glass).
  egui does not draw a shape's fill under an inside outline, so the outermost pixel ring
  of a shape is the outline alone. With egui's tint over a separate glass layer, that
  ring showed untinted blur as a bright, uneven line along the curves (glass reaching
  the edge) or the raw screen behind as a thicker border at the corners (glass 1px
  inside). The capsule's accent ring hid it; the results panel showed it.
- egui blends edges in sRGB, not linear light. A curve that looks smooth when zoomed can
  look stepped at normal viewing distance, where the eye adds up light: a 1-pixel
  outline gave off 82% of its straight sides' light around the panel's curves, varying
  by 12% along them. `Palette::outline` (2 points at 0.6 strength) gives 92%, varying by
  4%, with the straight sides' light unchanged. Judge edges by measuring in linear light
  across the line along each radius; summing sRGB values hides this (it read 5% for the
  1-pixel outline).
- On a monitor running HDR over 8 bits per channel the launcher shows single-pixel
  speckles, most visibly along the panel's border and the selected tile's rounded
  corners; on one with HDR off it does not. No screen capture shows them: a capture of the
  launcher on the HDR monitor had smooth edges, neighbouring pixels on the glass 0.09
  levels apart on average, and three frames 0.1 s apart matching. They are added after
  composition, on the way to the panel, so they cannot be fixed by drawing differently,
  and a capture cannot be used to judge them.
  The tint opacity is raised above the configured one when the screen behind is too
  bright (dark theme) or too dark (light theme) for the text; the screen is read just
  before showing.
- The glass window's changes reach the screen on their own schedule: Windows.UI.Composition
  commits them when the main thread's DispatcherQueue runs, which is sometimes a frame
  after egui's frame. Filmed while the results panel grew, 4 of 17 frames showed results
  drawn up to 52px past the glass. So a moving shape gives the glass what it covers this
  frame and the next (`motion::next_frame`, `LauncherApp::moving_glass_shape`); where the
  glass lands on time, it reaches one step past the outline for that frame.

## Running and testing

- `python tools/drive.py [--background checker|black|white] STEP...` runs a test copy
  (`ferrulauncher --test`) and drives it. Use this: the computer stays usable meanwhile.
  The test copy has its own data folder, a fixed position (bottom-right of the primary
  monitor), never takes focus, never hides by itself, and ignores the real mouse and
  keyboard; it takes commands over a local TCP connection and replies once two frames in
  a row have ended settled (one is not enough: an action can switch the view at the end
  of a settled frame, and an animation still moving counts as unsettled), with named state (theme, tint opacity, window rect, shapes, launch
  shortcut, pin search, and `waiting_for`: what it has not yet settled on, by name).
  `key` chords with Ctrl also set egui's `command`, as egui-winit does on Windows; text
  fields read it. A `click` sends its release a frame after its press, as real input
  arrives; a slider ignores a press and release in the same frame. Steps:
  `show`, `query TEXT`, `key ctrl+p`, `type TEXT`, `click X Y`, `right-click X Y`,
  `press X Y`, `release X Y` (the primary button alone, for dragging),
  `move X Y` (the pointer, for hover), `scroll X Y DOWN` (points; replies once the
  settings page stops easing), `capture NAME`, `layers NAME` (content window and
  glass window shown separately, with brightness statistics), `inspect` (windows, styles,
  regions, outer and client rectangles), `watch COMMAND` (captures while a command takes
  effect, for animations), `click-target X Y` (whether a click there counts as outside,
  by `dismiss`'s own check), `record-shortcut SHORTCUT|cancel` (ends a shortcut
  recording as the keyboard hook would; test mode has no hook), `send-message NAME`
  (a window message such as WM_NCPAINT, sent as Windows would), and
  `film NAME[@SECONDS] COMMAND` (captures the window's area as fast as possible for 0.6
  seconds while a command takes effect, every frame saved, for animations). Captures go to
  `%TEMP%\launcher-test\captures`. The script closes only what it started.
- `python tools/bench.py [--rounds N] [EXE ...]` times a release build in test mode:
  starting, opening, typing, scrolling, idle processor use and memory, as medians. Give it
  two executables to compare them (each with Everything3_x64.dll beside it). `type-every MS
  TEXT` types as a person would, without waiting for each letter's results, and
  `step-times` prints when each step of the last command ended.
- `python tools/check_hardware_acceleration.py [EXE]` switches the setting on and off in a
  test copy, hiding it in between, and compares the pictures; it also checks that clicks
  beside the shapes go through. Run it after any change to `gpu.rs`, `layered.rs` or the
  window's styles. With `VK_DRIVER_FILES=C:\none.json` set, Vulkan does not start.
- Answers in test mode: `tools/api_stand_in.py PORT LOG` is a local stand-in for the
  Messages API and OpenAI-compatible chat completions that streams replies in each API's
  format, fails on request ("fail-auth", "fail-credit", "fail-busy", and for chat
  completions "fail-model" and "fail-stream" in the question; also "refuse", "long",
  "slow"), and logs each request's body and credential headers. Run drive.py with
  `ANTHROPIC_BASE_URL=http://127.0.0.1:PORT` and `OPENAI_BASE_URL=http://127.0.0.1:PORT/v1`
  (every provider but Anthropic uses the latter in test mode); test mode refuses any other
  address. On the Answers page the provider pill is at window y 359: Anthropic x 264,
  OpenAI x 348, Gemini x 427, OpenRouter x 518, Custom x 610; the key field is at
  (505, 465). Settings reopens on the page last shown. Its
  key store is in memory, every provider starting from `LAUNCHER_TEST_API_KEY`, and never falls back to
  the user's own credentials; with no key it shows the no-key card. The SDK sends an API
  key as `authorization: Bearer …`, not `x-api-key`. The real API's replies, and
  Credential Manager itself (beyond `cargo test -- --ignored credential_round_trip`), are
  not covered.
- A menu fades in after the reply to the click that opened it, so send `state` a couple of
  times before capturing it. `query` leaves the text cursor at the start; `type` leaves it
  where typing does.
- Test mode's input skips winit. To check `event_loop`'s handling of Windows' own messages,
  build a copy without `raw_input.events.clear()` in `adjust_input` and post WM_KEYDOWN and
  WM_KEYUP to its window at least 200 ms apart (sooner, the key-up overtakes the character
  while a frame is drawn, which real input cannot do), and each click's messages together.
- Test mode cannot show focus behaviour or hiding on focus loss (`dismiss` is not
  started; only its click-target check is reachable), and its no-activate
  style alone keeps the Windhawk mod away, so it does not cover the normal window's
  eligibility for that mod.
- Installed copy: `%LOCALAPPDATA%\Programs\FerruLauncher\ferrulauncher.exe`, in the HKCU Run key
  as "FerruLauncher". `tools/install.ps1` copies a release build there, writes the Run entry
  and `start_with_windows = true`, and starts it. Run it from the Terminal panel, not
  from Bash: this app's writes to AppData and HKCU go to a private copy. It refuses to
  overwrite a running copy (the launcher has no Quit command; use Task Manager). `taskkill` without `/F`
  does not end it.
- `tools/package.ps1` builds the ZIP to publish (`target\package\ferrulauncher-<version>-windows-x64.zip`)
  from copies of the dependencies under `target`, with the C runtime linked in, and stops
  if the exe holds paths under the profile folder. Test it with
  `drive.py --exe <absolute path>` on the unpacked copy.
- Windows Defender has quarantined release builds as `Trojan:Win32/Bearfoos.A!ml`, a
  machine-learning detection (reported to Microsoft as a false positive, December 2026).
  A ferrulauncher.exe that vanishes or cannot be read is this.
- `ferrulauncher --show --no-hotkeys --query TEXT`: shows at once with TEXT typed and
  without the global hotkeys, so it can run beside another launcher.
  `ferrulauncher --toggle` shows or hides a running copy.
- `tools/capture_launcher.ps1 -OutFile x.png` screenshots the launcher. The
  computer-use screenshot does not show it (it is a tool window).
- `tools/windows_of.py ferrulauncher.exe` prints whether the window is visible and whether
  it has focus.
- `tools/send_keys.py ctrl+p down text:abc` types into the real launcher window with OS
  key events. It checks before every key event that the launcher has focus and stops
  otherwise, so that no key reaches another window.
  It, `capture_launcher.ps1` and `focus_window.py` take over the keyboard or the focus; prefer
  `drive.py`.
- `tools/focus_window.py Calculator` moves focus to another window, to test hiding.
- `python tools/mash_win.py [--runs N] [--taps N]` taps Win at the running launcher as a
  person mashing it would, and reports whether Start came to the front, with the window in
  front over time and the launcher's log lines. Its key events carry `KEYBOARD_STAND_IN`
  as extra information, which the hook treats as the keyboard's (it ignores other injected
  input). It takes focus while it runs, which interrupts anyone using the computer; it puts the
  window that was in front back. `--without-launcher` mashes with the launcher stopped,
  for controls against a stand-in hook.
- Cannot be tested by script: recording a shortcut with real keys, and RegisterHotKey
  refusing a combination. The Win tap also conflicts with
  Flow Launcher if that is running.
