# Gotchas

Things that are not obvious from the code and that cost time or damage a system when missed.

## HKCU inside a packaged (MSIX) app

If your shell runs inside a packaged app (for example the Claude desktop app), everything it starts, even through UAC, writes HKCU
into a private copy of the registry that the real session never sees. This lost Run keys, `ReplaceExplorer` and folder bindings.
HKLM is real.

- Start the installer (`install`, `update`) through `explorer.exe` (a shortcut, or `explorer.exe <bat>`). `scripts\update-plugin.ps1` does that itself.
- `reg query HKCU\...` from such a shell shows the copy, not the truth. To read the real value, run a `.bat` through `explorer.exe`.
- The installer itself runs elevated and may run as another administrator: `src/install/session.rs` finds the real user and writes
  their HKCU through `reg.exe` with the right hive (`i18n::reg::user_args`).

## The installer cannot run its own tests

`plugin-launcher.exe` has `test = false`: its manifest demands admin, so a test exe could not start from a normal shell. Testable
installer logic lives in modules registered as extra `[[test]]` targets in the root `Cargo.toml` (`selection.rs`, `task.rs`,
`install/put.rs`, `update/manifest.rs`, `update/swap.rs`, parts of `install/explorer/`). Such a file may use only `std` and the
`t!`/`tf!` macros. Put new pure logic there, not in a file that pulls in the whole `crate::*`.

## Install code was not run end to end

`src/install/` has not been run in full on a live system. Test one plugin at a time and read the install log
(`%ProgramData%\plugin-launcher\install.log`, UTF-8: `Get-Content -Encoding UTF8`). Success is `<plugin>: updated` or `installed`;
warnings follow `|`. Failure is `ERROR` (`ОШИБКА` in Russian).

## Replacing running exes

A running exe cannot be overwritten but can be renamed. Update code renames the old one to `<name>.exe.old`, copies the new one
and sweeps leftovers on the next run. New programs start from the next sign-in, reboot or restart by `rs-shell`. Do not "fix" this
with delete-and-copy.

## Starting programs after FreeConsole

A console exe started with a console of its own (a logon task, or `launch::program`) that calls `FreeConsole()` keeps the closed
console handles as its std handles. `Command` hands them to every child, and each start fails with "The handle is invalid"
(os error 6). Clear them once (`detach_console` in `ReShell/src/main.rs`), or give each `Command` null stdio (`quiet` in rs-shell).
Do not drop the error with `let _ =`: log it, or the failure is silent.

## Never run what hides or replaces the shell

`topbar` hides the taskbar, `rs` replaces Windows Search, `rust-explorer --desktop` takes over the desktop, and `rust-explorer` as the
shell disables `explorer.exe`. Running them to "try a change" changes the user's live session. Use the tests and
`scripts\shot-window.ps1` for the windows that are safe to open.

## One Cargo project lives outside the workspace

`plugins/rust-search` needs `panic = "unwind"` (its service threads must not take the process down). The workspace profile is
`panic = "abort"`. It has its own `target\` and `Cargo.lock`. `vendor/rust-glass` is another project. A workspace-wide
`cargo test` does not cover them: use `scripts\check.ps1`.

## Formatting

Code is hand-formatted and `rustfmt.toml` disables `cargo fmt`. Do not reformat files: match the neighbouring lines. Lints that the
code base accepts are listed in `[workspace.lints.clippy]` in the root `Cargo.toml`.

## Texts and tests

Unit tests expect Russian texts. In code that has tests write `lang!()` / `en!()` instead of `lang()`. New user-visible strings go
through `t!`/`tf!` with all languages. Without `ja:`/`pt:`/`zh:` and the other tags the English text is shown.

## Documentation exists in many languages

`README*.md` and `ROADMAP*.md` have several language versions. Change them together. Benchmarks in the README change only after a new
real measurement (`scripts\bench.ps1`). The note about the unsigned exe and SmartScreen stays until the exe is signed.

## Animation frames

- `common::pace` sends the WM_TIMERs of an animation at the display's own rate, 60 to 500 a second. A handler that moves something by
  a fixed step per tick runs four times as fast on a 240 Hz display: go by the time that has passed (`pace::now_ms`; GetTickCount64
  moves on only 64 times a second). `KillTimer` does not end a `pace::start`, `pace::stop` does.
- What only blinks or counts is no animation. Ask for the paint when the picture changes (`every` in `topbar/src/fly/draw.rs`), not
  for one per frame.
- The back buffer is a DIB section. A `CreateCompatibleBitmap` lies on the graphics card, and GDI+, icons and the texts read every
  rectangle back from there: the same frame took up to three times as long.
- Sending that buffer to the window is what a frame costs the graphics card (it shows up under csrss.exe). What only moves is copied
  inside the window (`BitBlt` from its DC to itself, see `paint` in `rust-settings/src/draw.rs`); send only what is new.
- Reading values from Windows in a painter costs more than drawing them (a page of Settings: 8 ms against 1). Read them when they
  change, not once per frame.

## Popup menus that stay white

Windows fades menus in. Seen on Windows 11 26H2 (26300): from some moment on it never has the rows of a fading menu drawn, in any
program. No WM_DRAWITEM comes, the menu stays white but for the rows the pointer passes. The cause in Windows is not known.

- Give every `TrackPopupMenu` / `TrackPopupMenuEx` `TPM_NOANIMATION`. Without `TPM_NONOTIFY`: that one also keeps back the messages below.
- The flag does not reach submenus. A window procedure that owns some hands its messages to `winrust_common::menu::paint_opened`,
  which has them painted once more.
- Menus of other programs (tray icons: Epic Games, Wallpaper Engine) are white as well. topbar ends the fade of every menu that comes up and has
  it painted once more by its own program (`plugins/topbar/src/white_menus.rs`). That covers the first menu of a menu bar too, for which
  `paint_opened` comes too early.
- A menu that fades is WS_EX_LAYERED until it is done; taking that style away ends the fade. What is drawn before the end is gone after it, so
  ask for the painting then.
- To see it without a screen: count the WM_DRAWITEMs of a menu opened on a desktop of its own (`CreateDesktop`). That shows the fault, not that
  a repair works: rows drawn during the fade count too. Look at the screen for that (`menus_are_there_at_once`, by hand).
- The fade is the Windows setting "Fade or slide menus into view" (SPI_SETMENUANIMATION). It is the user's: we only read it.
