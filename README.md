# Taskbar World Clock

A lightweight Windows clock that displays multiple time zones directly in the taskbar.

Right-click the notification-area icon and choose **Settings** to add time zones, edit their taskbar labels, remove clocks, and choose 12-hour or 24-hour time. Clocks are stored per Windows user. Up to 12 clocks can be configured; when the taskbar has room for fewer, the visible clocks rotate through the selected list.

The app only displays clocks in the taskbar. It does not create desktop clock widgets or change Windows' own system clock.

## Build

Requires Rust with the `x86_64-pc-windows-msvc` target and Visual Studio C++ Build Tools.

```powershell
cargo build --release
```
