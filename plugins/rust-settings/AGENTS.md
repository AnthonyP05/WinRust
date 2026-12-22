# rust-settings

Settings app: Win+I and the bar menus open it instead of Windows Settings (so it works without Explorer). Test with
`scripts\check.ps1 -p rust-settings`; look at it with `scripts\shot-window.ps1 rust-settings out.png`.
It changes real system state (display mode, volume, Wi-Fi, services): run it only for a safe look, not to try risky pages.

The window is `main.rs` (types, state, entry) plus feature modules that use documented Win32 or WinRT calls only: no `reg.exe`, no
shell, no strings run as commands.

| File under `src/` | What |
|---|---|
| `rows.rs` | the rows of every page |
| `draw.rs` | drawing the window |
| `handlers.rs`, `input.rs` | window-procedure arms; clicks, navigation, running commands |
| `labels.rs`, `prompts.rs` | current values as text; text prompt and Wi-Fi dialogs |
| `sys.rs` | registry reads and writes |
| `display.rs` | resolution, refresh rate, orientation, scale, HDR, night light |
| `audio.rs` | volume, mute, device lists (uses `winrust-common` feature `audio`) |
| `net.rs`, `wifi.rs`, `hotspot.rs`, `bt.rs` | adapters, WLAN API, mobile hotspot, Bluetooth and airplane mode |
| `power.rs` | battery, power plan, drive space |
| `security.rs`, `wu.rs` | Security Center and Defender; Windows Update Agent |
| `live.rs` | video wallpapers from the Wallpaper Engine Workshop (played by `plugins/rs-wallpaper`) |
| `ext.rs`, `menu.rs` | proxy, VPN, disk cleanup; the right-click menu extensions |

Painting: call `changed(hwnd)` when a value or the page changed, `redraw(hwnd, part)` when only the pointer or a scroll did. `redraw` keeps
the values as read (asking Windows for a page of them can take 8 ms, drawing it takes 1). What moves goes through `home::FX`: wrapped in
`within(area, ...)` only `area` is drawn again for each frame, else the whole window. Do not call `InvalidateRect` directly.

While only the scroll of a page moves, the window copies its own rows (`BitBlt` from its DC to itself, which stays on the graphics card) and
`paint` sends just the rows that came into view. Sending all of them each frame costs the graphics card about three times as much.

A page that has no own implementation opens Windows' Settings page (`common::settings`), which works only while Explorer is the shell.
