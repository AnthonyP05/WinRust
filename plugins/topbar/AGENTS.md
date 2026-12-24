# topbar

The taskbar replacement. `main.rs` holds types, shared state, the window procedure and `main`; `fly.rs` is the flyouts (Start, Wi-Fi, volume, calendar). Do not start the bar to try a change unless asked: it hides the Windows taskbar. Test with `scripts\check.ps1 -p topbar`.

| File under `src/` | What |
|---|---|
| `activate.rs` | bringing a window to the front, opening and closing apps. |
| `alt_order.rs` | Alt+Tab order for the switcher, and when the mouse picks in it |
| `anim.rs` | easing, hover and press animation, the bar sliding in and out. |
| `app_icon.rs` | The app-icon size rule, kept free of Windows calls so it can be tested on any host. |
| `appmenu.rs` | the right click menu of a button and moving the bar between monitors. |
| `apps.rs` | programs, shortcuts, package ids and their icons. |
| `buttons.rs` | the window list, the buttons, their order, layout and hit testing. |
| `clip.rs` | Win+Shift+S: interactive snip overlay (Region/Window/Full), inline annotations (Pen/Box/Arrow/Blur), Pin, Edit, Save, Copy. Win+Shift+R opens it on Video: the selection is recorded by `rec.rs`. `topbar --clip [video]` opens it without a bar. |
| `clip/ui.rs` | Pure layout, hit-testing, and geometry for the snip overlay (host-tested). |
| `clock.rs` | clock texts, their settings, and the Discord badge. |
| `discord.rs` | Discord's unread count, read from its window title ("(3) Discord \| Friends"). Under Explorer the app's own ove |
| `edgeline.rs` | the thin black line a hidden bar leaves at its edge: without it a maximized window covers the whole screen, Windows hands it straight to the display and the pointer may jump. |
| `emoji.rs` | Win+. / Win+; without Explorer (#581): borderless Windows 11 Fluent emoji & symbol picker. Captures the foregr |
| `emoji_data.rs` | Generated from Unicode emoji-test.txt (fully-qualified, base emojis). |
| `events.rs` | window events and the keyboard hook helpers. |
| `file_manager.rs` | The old File Explorer shortcut and the default Rust shortcut are aliases only while Rust Explorer handles fold |
| `fit.rs` | how long the bar must be to fit its buttons (pure, tested) |
| `fly.rs` | Own flyouts instead of the stock Windows ones: Start (search + all apps + power), Wi-Fi, volume, battery (+ br |
| `fly/appicons.rs` | loading icons of the Start list in the background. |
| `fly/calendar.rs` | the month grid and reminders. |
| `fly/draw.rs` | drawing the flyouts. |
| `fly/menus.rs` | context menus and the output device list. |
| `fly/radio.rs` | Wi-Fi networks, the radio and brightness. |
| `fly/start.rs` | Start: the app list, groups, search scoring and pins. |
| `fly/start_pins_ui.rs` | Start pinned-page layout, drag-and-drop, open group overlay, and inline group rename. |
| `fly/tiles.rs` | the quick settings tiles, sliders and the media card. |
| `fullscreen.rs` | getting out of the way of full screen windows. |
| `gesture.rs` | three-finger touchpad swipes: which gesture a stream of contacts is, and whether Windows' setting leaves it to the bar (pure, tested). |
| `geometry.rs` | where the bar and its parts go: sides, floating mode, DPI scaling and widths. |
| `grouping.rs` | Which taskbar buttons windows share. One button per app, but a generic host process (Store apps in Application |
| `hist.rs` | Win+V without Explorer (#171): the bar listens to the clipboard and keeps the last texts copied; Win+V lists t |
| `icon_contrast.rs` | readable variants of tray and app icons |
| `island.rs` | the Dynamic Island, a pill (or a notch hanging from the top edge) in the middle of the top of the primary scre |
| `lang.rs` | the keyboard layout button |
| `launch.rs` | starting our other programs and media keys. |
| `link.rs` | Which network icon the bar shows: the connection in use, not just any adapter that happens to be connected. Pu |
| `load.rs` | tests only, by hand: what the timers, a window event and a picture of the bar cost in processor time. Run it before and after a change to them |
| `notif.rs` | The notifications under the calendar (#126): Windows keeps them, UserNotificationListener reads and dismisses |
| `options.rs` | the settings files and use counters. |
| `paint.rs` | drawing the bar. |
| `pinmatch.rs` | Which pin a window belongs to: the rule that puts a window on a pinned button, kept apart from the Win32 code |
| `pins.rs` | pinned apps: load, pin, unpin, drop a file on the bar. |
| `placement.rs` | the work area and how windows fit around the bar. |
| `popups.rs` | the small flyout popup and the hover tooltips. |
| `power.rs` | the power button, its menus and the keys in front of the pins. |
| `progress.rs` | progress lines on the app buttons (`ITaskbarList3::SetProgressValue` / `SetProgressState`) |
| `preview_material.rs` | Per-pixel background for the two window preview popups. A normal DWM window, rather than a layered window, kee |
| `quick.rs` | the quick settings states and switches |
| `rec.rs` | screen recording: the session, its frame and the small window with the time and Stop. Recording tests need an unlocked desktop: `cargo test -p topbar --bin topbar recording_ -- --ignored --test-threads 1` |
| `rec/gpu.rs` | the pictures through Desktop Duplication, all on the graphics card (a 4K screen is too slow through GDI, the fallback in `rec.rs`) |
| `rec/mp4.rs` | the MP4 file through Media Foundation (its DLLs are loaded by hand: "N" editions have none) |
| `rec/plan.rs` | sizes, bit rate, clock, filling silence, where the small window goes (pure, tested) |
| `rec/sound.rs` | what the computer plays (WASAPI loopback) |
| `rem.rs` | Reminders of the calendar flyout: added for a day with "HH:MM text", kept in `%APPDATA%\topbar-reminders.txt` |
| `run.rs` | the keyboard hook and the Win-key shortcuts |
| `second.rs` | a bar on every other monitor (#124), like Windows 11's: Start, the same pins and windows, the clock, and the t |
| `settings.rs` | the bar's settings window (the gear, "Bar settings" in the bar's right-click menu): sections on the left, the |
| `shot.rs` | PrtSc screenshots without Explorer |
| `slider.rs` | The quick-panel sliders' arithmetic, on its own so the rules can be tested without Windows. / The brightness a |
| `snap.rs` | snapping, sticking and tiling windows. |
| `snip.rs` | which capture hotkey the bar takes for itself |
| `start_pins.rs` | Start menu Pinned Start Apps and Pinned Groups: pure data model, persistence, and drop-zone math (tested on the host). |
| `status.rs` | volume, battery, network and other status readings |
| `switcher.rs` | the Alt+Tab grid. |
| `taskbar.rs` | hiding the stock Windows taskbar and bringing it back. |
| `thumbs.rs` | window cards with live DWM previews: the Alt+Tab grid and the previews above an app button (#92). |
| `touchpad.rs` | the precision touchpad's contacts through Raw Input, put together into frames for `gesture.rs`; acts on a recognized swipe. |
| `tray.rs` | the tray host and its icons |
| `tray_icon.rs` | The rule for a tray icon update (NIF_ICON), kept free of Windows types so it can be tested on any host. |
| `widgets.rs` | widgets: the built-in processor and memory ones (#205) and the mods'. The `widget` blocks of the mods run in r |
| `white_menus.rs` | other programs' menus open at once: ends Windows' fade and has them painted, which Windows can forget |
| `wmi.rs` | WMI over COM: what used to be a PowerShell `Get-CimInstance` (~0.5 s and a new process per call). / Connects t |
| `workarea.rs` | The strip the bar reserves on a monitor: pure geometry, kept apart from the Win32 code so it also compiles and |

## Keeping it cheap

The bar runs all day, so nothing may run while nothing changes:

- A window event goes through `events::windows_changed`: sure ones (a window that has a button) and maybes (one that came up), looked at together on timer 8. Do not call `refresh_windows` from an event.
- An animation says what moves with `paint::drawn(from, to)` right after drawing it; the next picture then redraws only that. Without it the whole bar is drawn again, up to 240 times a second.
- Readings only the bar shows are skipped while `unseen()` and read again by `fresh_status` when it comes back.
- Timer 3 (`fs_watch`) compares a few cheap values and calls `fs_update` only for a new one. What `fs_update` starts to depend on has to be in `Look`, or can wait for the 1 s tick.
- A new timer of the bar's window needs a number no arm of `wndproc` has yet (a test checks): of two arms with one number only the first ever runs, at the pace of both.
