use crate::{
    settings::{Clock, Settings},
    taskbar::{self, Location, Tracker},
    time::{self, Zone},
};
use std::{mem::zeroed, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::EnableWindow, Shell::*,
        WindowsAndMessaging::*,
    },
};
use windows_sys::w;

const HOST_CLASS: windows_sys::core::PCWSTR = windows_sys::w!("TaskbarWorldClock.Host.v1");
const CLOCK_CLASS: windows_sys::core::PCWSTR = windows_sys::w!("TaskbarWorldClock.Overlay.v1");
const SETTINGS_CLASS: windows_sys::core::PCWSTR = windows_sys::w!("TaskbarWorldClock.Settings.v1");
const TRAY_MESSAGE: u32 = WM_APP + 1;
const SETTINGS_COMMAND: u32 = 1;
const EXIT_COMMAND: u32 = 2;
const CLOCK_LIST: i32 = 101;
const ZONE_LIST: i32 = 102;
const LABEL_EDIT: i32 = 103;
const ADD_CLOCK: i32 = 104;
const REMOVE_CLOCK: i32 = 105;
const TWELVE_HOUR: i32 = 106;
const SAVE_SETTINGS: i32 = 107;
const CANCEL_SETTINGS: i32 = 108;
const ZONE_SEARCH: i32 = 109;
const MAX_LABEL_CHARS: usize = 36;

struct AppState {
    host: HWND,
    overlay: HWND,
    tracker: Tracker,
    location: Option<Location>,
    settings: Settings,
    zones: Vec<Zone>,
    tick: u32,
    taskbar_created: u32,
    last_minute: u64,
    last_page: usize,
    redraw: bool,
}

struct Editor {
    list: HWND,
    zones: HWND,
    search: HWND,
    label: HWND,
    twelve: HWND,
    draft: Settings,
    selected: usize,
    loading: bool,
}

thread_local! {
    static APP: std::cell::RefCell<Option<AppState>> = const { std::cell::RefCell::new(None) };
    static EDITOR: std::cell::RefCell<Option<Editor>> = const { std::cell::RefCell::new(None) };
    static EDITOR_WINDOW: std::cell::Cell<HWND> = const { std::cell::Cell::new(null_mut()) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

unsafe fn update_overlay() {
    APP.with(|app| {
        let mut app = app.borrow_mut();
        let Some(state) = app.as_mut() else { return };
        let mut location_changed = false;
        while let Ok(location) = state.tracker.rx.try_recv() {
            location_changed |= match (state.location, location) {
                (Some(old), Some(new)) => {
                    !taskbar::same_rect(old.bar, new.bar)
                        || !taskbar::same_rect(old.tray, new.tray)
                        || old.buttons_end != new.buttons_end
                        || old.foreground != new.foreground
                }
                (None, None) => false,
                _ => true,
            };
            state.location = location;
        }
        state.tick = state.tick.wrapping_add(1);
        let Some(location) = state.location else {
            state.redraw = true;
            unsafe { ShowWindow(state.overlay, SW_HIDE) };
            return;
        };
        let Some((native_bar, native_bounds)) = (unsafe { taskbar::native_bar() }) else {
            state.redraw = true;
            unsafe { ShowWindow(state.overlay, SW_HIDE) };
            return;
        };
        if !taskbar::same_rect(location.bar, native_bounds) {
            state.redraw = true;
            unsafe { ShowWindow(state.overlay, SW_HIDE) };
            return;
        }
        let count = state.settings.clocks.len();
        let dpi = unsafe { GetDpiForWindow(native_bar).max(96) };
        let Some((lane, slots)) = taskbar::lane(location, count, dpi, true) else {
            state.redraw = true;
            unsafe { ShowWindow(state.overlay, SW_HIDE) };
            return;
        };
        let utc = time::utc_now();
        let minute = (((utc.wYear as u64 * 13 + utc.wMonth as u64) * 32 + utc.wDay as u64) * 24
            + utc.wHour as u64)
            * 60
            + utc.wMinute as u64;
        let page = ((state.tick / 24) as usize) % count.div_ceil(slots).max(1);
        let changed = state.redraw
            || location_changed
            || state.last_minute != minute
            || state.last_page != page;
        state.last_minute = minute;
        state.last_page = page;
        state.redraw = false;
        let mut previous: RECT = unsafe { zeroed() };
        unsafe {
            taskbar::attach_overlay_owner(state.overlay, native_bar);
            GetWindowRect(state.overlay, &mut previous);
            let visible = IsWindowVisible(state.overlay) != 0;
            if !visible
                || !taskbar::same_rect(
                    previous,
                    RECT {
                        left: lane.left,
                        top: lane.top,
                        right: lane.right,
                        bottom: lane.bottom,
                    },
                )
            {
                SetWindowPos(
                    state.overlay,
                    HWND_TOPMOST,
                    lane.left,
                    lane.top,
                    lane.right - lane.left,
                    lane.bottom - lane.top,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | if visible { 0 } else { SWP_SHOWWINDOW },
                );
            }
            if changed {
                InvalidateRect(state.overlay, null_mut(), 1);
            }
        }
    });
}

unsafe fn draw_clocks(hwnd: HWND, dc: HDC, area: RECT) {
    APP.with(|app| {
        let app = app.borrow();
        let Some(state) = app.as_ref() else { return };
        let count = state.settings.clocks.len();
        if count == 0 {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(hwnd).max(96) };
        let Some((lane, slots)) = state
            .location
            .and_then(|location| taskbar::lane(location, count, dpi, true))
        else {
            return;
        };
        let vertical = state.location.is_some_and(Location::vertical);
        let slot_width = if vertical {
            area.right - area.left
        } else {
            (area.right - area.left) / slots as i32
        };
        let slot_height = if vertical {
            (area.bottom - area.top) / slots as i32
        } else {
            area.bottom - area.top
        };
        let pages = count.div_ceil(slots).max(1);
        let page = ((state.tick / 24) as usize) % pages;
        let start = ((page * slots).min(count.saturating_sub(slots))).min(count - 1);
        let pad = ((3 * dpi as i64 + 48) / 96) as i32;
        let label_size = ((10 * dpi as i64 + 48) / 96) as i32;
        let time_size = ((13 * dpi as i64 + 48) / 96) as i32;
        let label_font = unsafe { create_font(label_size, 400) };
        let time_font = unsafe { create_font(time_size, 600) };
        let old_font = unsafe { SelectObject(dc, label_font) };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(
                dc,
                if state
                    .location
                    .is_some_and(|location| location.foreground == 0x181818)
                {
                    rgb(24, 24, 24)
                } else {
                    rgb(245, 245, 245)
                },
            );
        }
        let visible = count.min(slots);
        for offset in 0..visible {
            let index = start + offset;
            if index >= count {
                break;
            }
            let clock = &state.settings.clocks[index];
            let Some(zone) = state.zones.iter().find(|zone| zone.key == clock.zone) else {
                continue;
            };
            let Some(local) = time::convert(zone, &time::utc_now()) else {
                continue;
            };
            let left = area.left
                + if vertical {
                    0
                } else {
                    offset as i32 * slot_width
                };
            let top = area.top
                + if vertical {
                    offset as i32 * slot_height
                } else {
                    0
                };
            let cell = RECT {
                left: left + pad,
                top: top + pad,
                right: left + slot_width - pad,
                bottom: top + slot_height - pad,
            };
            let tile = unsafe { CreateSolidBrush(rgb(20, 20, 20)) };
            unsafe {
                FillRect(dc, &cell, tile);
                DeleteObject(tile);
            }
            let label_h = (slot_height / 2).max(label_size + 1);
            let mut label_rect = RECT {
                top: cell.top,
                bottom: (cell.top + label_h).min(cell.bottom),
                ..cell
            };
            let label = wide(&clock.label);
            unsafe {
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    (label.len() - 1) as i32,
                    &mut label_rect,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(dc, time_font);
                let time = wide(&time::clock(&local, state.settings.twelve_hour));
                let mut time_rect = RECT {
                    top: label_rect.bottom,
                    bottom: cell.bottom,
                    ..cell
                };
                DrawTextW(
                    dc,
                    time.as_ptr(),
                    (time.len() - 1) as i32,
                    &mut time_rect,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(dc, label_font);
            }
        }
        unsafe {
            SelectObject(dc, old_font);
            DeleteObject(label_font);
            DeleteObject(time_font);
        }
        let _ = lane;
    });
}

unsafe fn create_font(size: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            ANTIALIASED_QUALITY as u32,
            0,
            wide("Segoe UI").as_ptr(),
        )
    }
}

unsafe fn add_tray_icon(hwnd: HWND) -> bool {
    unsafe {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = TRAY_MESSAGE;
        data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        let tip = wide("Taskbar World Clock");
        let tip_length = tip.len().min(data.szTip.len());
        data.szTip[..tip_length].copy_from_slice(&tip[..tip_length]);
        let added = Shell_NotifyIconW(NIM_ADD, &data) != 0;
        if added {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        added
    }
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..zeroed()
        };
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, SETTINGS_COMMAND as usize, w!("Settings"));
        AppendMenuW(menu, MF_STRING, EXIT_COMMAND as usize, w!("Exit"));
        let mut point: POINT = zeroed();
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            0,
            hwnd,
            null_mut(),
        );
        DestroyMenu(menu);
    }
}

unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            TRAY_MESSAGE => {
                let event = (lparam as u32) & 0xffff;
                if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                    show_tray_menu(hwnd);
                } else if event == WM_LBUTTONDBLCLK || event == NIN_SELECT {
                    open_settings(hwnd);
                }
                0
            }
            WM_COMMAND => {
                match (wparam & 0xffff) as u32 {
                    SETTINGS_COMMAND => open_settings(hwnd),
                    EXIT_COMMAND => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_TIMER => {
                update_overlay();
                0
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                update_overlay();
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_TIMECHANGE => {
                update_overlay();
                0
            }
            message
                if message != 0
                    && APP.with(|app| {
                        app.borrow()
                            .as_ref()
                            .is_some_and(|state| message == state.taskbar_created)
                    }) =>
            {
                add_tray_icon(hwnd);
                update_overlay();
                0
            }
            WM_DESTROY => {
                remove_tray_icon(hwnd);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe extern "system" fn clock_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rect: RECT = zeroed();
                GetClientRect(hwnd, &mut rect);
                let magenta = CreateSolidBrush(rgb(255, 0, 255));
                FillRect(dc, &rect, magenta);
                DeleteObject(magenta);
                draw_clocks(hwnd, dc, rect);
                EndPaint(hwnd, &ps);
                0
            }
            WM_ERASEBKGND => 1,
            WM_NCHITTEST => HTTRANSPARENT as isize,
            WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn open_settings(owner: HWND) {
    let existing = EDITOR_WINDOW.with(|window| window.get());
    if !existing.is_null() && unsafe { IsWindow(existing) != 0 } {
        unsafe {
            ShowWindow(existing, SW_SHOWNORMAL);
            SetForegroundWindow(existing);
        }
        return;
    }
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            SETTINGS_CLASS,
            w!("Taskbar World Clock Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            520,
            360,
            owner,
            null_mut(),
            instance,
            null_mut(),
        );
        if !hwnd.is_null() {
            EDITOR_WINDOW.with(|window| window.set(hwnd));
            ShowWindow(hwnd, SW_SHOWNORMAL);
            UpdateWindow(hwnd);
        }
    }
}

fn editor_control(parent: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(parent, id) }
}

unsafe fn create_editor_controls(hwnd: HWND) {
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let make = |class: windows_sys::core::PCWSTR,
                    text: windows_sys::core::PCWSTR,
                    id: i32,
                    x: i32,
                    y: i32,
                    width: i32,
                    height: i32,
                    style: u32| {
            CreateWindowExW(
                0,
                class,
                text,
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                width,
                height,
                hwnd,
                id as HMENU,
                instance,
                null_mut(),
            )
        };
        make(w!("STATIC"), w!("Taskbar clocks"), 0, 16, 14, 180, 22, 0);
        let list = make(
            w!("LISTBOX"),
            w!(""),
            CLOCK_LIST,
            16,
            40,
            205,
            218,
            LBS_NOTIFY as u32 | WS_BORDER | WS_VSCROLL | WS_TABSTOP,
        );
        make(
            w!("STATIC"),
            w!("Search time zones"),
            0,
            240,
            40,
            220,
            20,
            0,
        );
        let search = make(
            w!("EDIT"),
            w!(""),
            ZONE_SEARCH,
            240,
            62,
            250,
            26,
            WS_BORDER | ES_AUTOHSCROLL as u32 | WS_TABSTOP,
        );
        let zones_combo = make(
            w!("COMBOBOX"),
            w!(""),
            ZONE_LIST,
            240,
            94,
            250,
            260,
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP,
        );
        make(w!("STATIC"), w!("Taskbar label"), 0, 240, 137, 220, 20, 0);
        let label = make(
            w!("EDIT"),
            w!(""),
            LABEL_EDIT,
            240,
            159,
            250,
            26,
            WS_BORDER | ES_AUTOHSCROLL as u32 | WS_TABSTOP,
        );
        let add = make(
            w!("BUTTON"),
            w!("Add selected zone"),
            ADD_CLOCK,
            240,
            198,
            250,
            30,
            BS_PUSHBUTTON as u32 | WS_TABSTOP,
        );
        let remove = make(
            w!("BUTTON"),
            w!("Remove selected clock"),
            REMOVE_CLOCK,
            16,
            266,
            205,
            30,
            BS_PUSHBUTTON as u32 | WS_TABSTOP,
        );
        let twelve = make(
            w!("BUTTON"),
            w!("Use 12-hour time"),
            TWELVE_HOUR,
            240,
            236,
            250,
            28,
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        );
        let save = make(
            w!("BUTTON"),
            w!("Save"),
            SAVE_SETTINGS,
            326,
            290,
            76,
            28,
            BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
        );
        let cancel = make(
            w!("BUTTON"),
            w!("Cancel"),
            CANCEL_SETTINGS,
            414,
            290,
            76,
            28,
            BS_PUSHBUTTON as u32 | WS_TABSTOP,
        );
        let _ = (add, remove, save, cancel);
        let draft = APP.with(|app| {
            let app = app.borrow();
            let state = app.as_ref().expect("application initialized");
            state.settings.clone()
        });
        SendMessageW(
            twelve,
            BM_SETCHECK,
            if draft.twelve_hour { 1 } else { 0 } as usize,
            0,
        );
        EDITOR.with(|editor| {
            *editor.borrow_mut() = Some(Editor {
                list,
                zones: zones_combo,
                search,
                label,
                twelve,
                draft,
                selected: 0,
                loading: true,
            });
        });
        EDITOR.with(|editor| {
            if let Some(editor) = editor.borrow_mut().as_mut() {
                filter_zone_combo(editor);
                refresh_editor(hwnd, editor);
                editor.loading = false;
            }
        });
    }
}

fn filter_zone_combo(editor: &mut Editor) {
    let mut query = [0u16; 128];
    unsafe {
        GetWindowTextW(editor.search, query.as_mut_ptr(), query.len() as i32);
        SendMessageW(editor.zones, CB_RESETCONTENT, 0, 0);
    }
    let query = String::from_utf16_lossy(
        &query[..query
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(query.len())],
    )
    .to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    APP.with(|app| {
        let app = app.borrow();
        let Some(state) = app.as_ref() else { return };
        let current = editor
            .draft
            .clocks
            .get(editor.selected)
            .map(|clock| clock.zone.as_str())
            .unwrap_or_default();
        let mut selected = None;
        for (index, zone) in state.zones.iter().enumerate() {
            let searchable = format!("{} {}", zone.display, zone.key).to_lowercase();
            if !words.iter().all(|word| searchable.contains(word)) {
                continue;
            }
            let row = unsafe {
                SendMessageW(
                    editor.zones,
                    CB_ADDSTRING,
                    0,
                    time::wide(&zone.display).as_ptr() as isize,
                )
            };
            if row >= 0 {
                unsafe { SendMessageW(editor.zones, CB_SETITEMDATA, row as usize, index as isize) };
                if zone.key == current {
                    selected = Some(row as usize);
                }
            }
        }
        if let Some(selected) = selected {
            unsafe { SendMessageW(editor.zones, CB_SETCURSEL, selected, 0) };
        } else if unsafe { SendMessageW(editor.zones, CB_GETCOUNT, 0, 0) } > 0 {
            unsafe { SendMessageW(editor.zones, CB_SETCURSEL, 0, 0) };
        }
    });
}

unsafe fn refresh_editor_list(hwnd: HWND, editor: &mut Editor) {
    unsafe {
        SendMessageW(editor.list, WM_SETREDRAW, 0, 0);
        SendMessageW(editor.list, LB_RESETCONTENT, 0, 0);
        for clock in &editor.draft.clocks {
            SendMessageW(
                editor.list,
                LB_ADDSTRING,
                0,
                time::wide(&clock.label).as_ptr() as isize,
            );
        }
        if !editor.draft.clocks.is_empty() {
            editor.selected = editor.selected.min(editor.draft.clocks.len() - 1);
            SendMessageW(editor.list, LB_SETCURSEL, editor.selected, 0);
        }
        EnableWindow(
            editor_control(hwnd, REMOVE_CLOCK),
            (editor.draft.clocks.len() > 1) as i32,
        );
        EnableWindow(
            editor_control(hwnd, ADD_CLOCK),
            (editor.draft.clocks.len() < taskbar::MAX_CLOCKS) as i32,
        );
        SendMessageW(editor.list, WM_SETREDRAW, 1, 0);
        InvalidateRect(editor.list, null_mut(), 1);
    }
}

unsafe fn refresh_editor(hwnd: HWND, editor: &mut Editor) {
    unsafe {
        refresh_editor_list(hwnd, editor);
        if let Some(clock) = editor.draft.clocks.get(editor.selected) {
            SetWindowTextW(editor.label, time::wide(&clock.label).as_ptr());
            filter_zone_combo(editor);
        }
    }
}

fn short_label(zone: &Zone) -> String {
    if zone.key == "@local" {
        return "Local".into();
    }
    let display = zone
        .display
        .split_once(')')
        .map_or(zone.display.as_str(), |(_, name)| name.trim());
    display
        .rsplit(',')
        .next()
        .unwrap_or(display)
        .trim()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect()
}

unsafe fn save_editor(hwnd: HWND) {
    let settings = EDITOR.with(|editor| {
        let mut editor = editor.borrow_mut();
        let editor = editor.as_mut()?;
        let mut text = [0u16; 128];
        unsafe { GetWindowTextW(editor.label, text.as_mut_ptr(), text.len() as i32) };
        if let Some(clock) = editor.draft.clocks.get_mut(editor.selected) {
            clock.label = String::from_utf16_lossy(
                &text[..text
                    .iter()
                    .position(|value| *value == 0)
                    .unwrap_or(text.len())],
            );
        }
        let mut draft = editor.draft.clone();
        draft.twelve_hour = unsafe { SendMessageW(editor.twelve, BM_GETCHECK, 0, 0) == 1 };
        for clock in &mut draft.clocks {
            clock.label = clock.label.trim().to_owned();
        }
        Some(draft)
    });
    let Some(settings) = settings else { return };
    if settings.clocks.iter().any(|clock| clock.label.is_empty()) {
        unsafe {
            MessageBoxW(
                hwnd,
                w!("Give every clock a label before saving."),
                w!("Taskbar World Clock"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        return;
    }
    if let Err(message) = settings.save() {
        unsafe {
            MessageBoxW(
                hwnd,
                time::wide(&message).as_ptr(),
                w!("Taskbar World Clock"),
                MB_OK | MB_ICONERROR,
            );
        }
        return;
    }
    APP.with(|app| {
        if let Some(state) = app.borrow_mut().as_mut() {
            state.settings = settings;
            state.redraw = true;
        }
    });
    unsafe {
        DestroyWindow(hwnd);
        update_overlay();
    }
}

unsafe fn editor_command(hwnd: HWND, id: i32, notification: u32) {
    let mut save = false;
    let mut close = false;
    EDITOR.with(|slot| {
        let mut current = slot.borrow_mut();
        let Some(editor) = current.as_mut() else {
            return;
        };
        if editor.loading {
            return;
        }
        match id {
            CLOCK_LIST if notification == LBN_SELCHANGE => {
                let selected = unsafe { SendMessageW(editor.list, LB_GETCURSEL, 0, 0) };
                if selected >= 0 {
                    editor.selected = selected as usize;
                    unsafe { refresh_editor(hwnd, editor) };
                }
            }
            LABEL_EDIT if notification == EN_CHANGE => {
                let mut text = [0u16; 128];
                unsafe { GetWindowTextW(editor.label, text.as_mut_ptr(), text.len() as i32) };
                if let Some(clock) = editor.draft.clocks.get_mut(editor.selected) {
                    clock.label = String::from_utf16_lossy(
                        &text[..text
                            .iter()
                            .position(|value| *value == 0)
                            .unwrap_or(text.len())],
                    );
                }
            }
            ZONE_SEARCH if notification == EN_CHANGE => filter_zone_combo(editor),
            ZONE_LIST if notification == CBN_SELCHANGE => {
                let row = unsafe { SendMessageW(editor.zones, CB_GETCURSEL, 0, 0) };
                let selected = if row >= 0 {
                    unsafe { SendMessageW(editor.zones, CB_GETITEMDATA, row as usize, 0) }
                } else {
                    -1
                };
                APP.with(|app| {
                    if let Some(state) = app.borrow().as_ref()
                        && selected >= 0
                        && let Some(zone) = state.zones.get(selected as usize)
                        && let Some(clock) = editor.draft.clocks.get_mut(editor.selected)
                    {
                        clock.zone.clone_from(&zone.key);
                    }
                });
            }
            ADD_CLOCK => {
                let row = unsafe { SendMessageW(editor.zones, CB_GETCURSEL, 0, 0) };
                let selected = if row >= 0 {
                    unsafe { SendMessageW(editor.zones, CB_GETITEMDATA, row as usize, 0) }
                } else {
                    -1
                };
                APP.with(|app| {
                    if let Some(state) = app.borrow().as_ref()
                        && selected >= 0
                        && let Some(zone) = state.zones.get(selected as usize)
                        && editor.draft.clocks.len() < taskbar::MAX_CLOCKS
                    {
                        editor.draft.clocks.push(Clock {
                            zone: zone.key.clone(),
                            label: short_label(zone),
                        });
                        editor.selected = editor.draft.clocks.len() - 1;
                    }
                });
                unsafe { refresh_editor(hwnd, editor) };
            }
            REMOVE_CLOCK => {
                if editor.draft.clocks.len() > 1 && editor.selected < editor.draft.clocks.len() {
                    editor.draft.clocks.remove(editor.selected);
                    editor.selected = editor.selected.min(editor.draft.clocks.len() - 1);
                    unsafe { refresh_editor(hwnd, editor) };
                }
            }
            SAVE_SETTINGS => save = true,
            CANCEL_SETTINGS => close = true,
            _ => {}
        }
    });
    if save {
        unsafe { save_editor(hwnd) };
    } else if close {
        unsafe { DestroyWindow(hwnd) };
    }
}

unsafe extern "system" fn settings_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                create_editor_controls(hwnd);
                0
            }
            WM_COMMAND => {
                editor_command(
                    hwnd,
                    (wparam & 0xffff) as i32,
                    ((wparam >> 16) & 0xffff) as u32,
                );
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                EDITOR.with(|editor| *editor.borrow_mut() = None);
                EDITOR_WINDOW.with(|window| window.set(null_mut()));
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

pub fn run() {
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let icon = LoadIconW(null_mut(), IDI_APPLICATION);
        for (class, proc) in [
            (
                HOST_CLASS,
                host_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
            (
                CLOCK_CLASS,
                clock_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
            (
                SETTINGS_CLASS,
                settings_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
        ] {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hIcon: icon,
                hIconSm: icon,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
                lpszClassName: class,
                ..zeroed()
            };
            if RegisterClassExW(&wc) == 0 {
                return;
            }
        }

        let host = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            HOST_CLASS,
            w!("Taskbar World Clock Host"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        let overlay = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            CLOCK_CLASS,
            w!("Taskbar World Clock"),
            WS_POPUP,
            0,
            0,
            100,
            32,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if host.is_null() || overlay.is_null() {
            if !host.is_null() {
                DestroyWindow(host);
            }
            if !overlay.is_null() {
                DestroyWindow(overlay);
            }
            return;
        }

        SetLayeredWindowAttributes(overlay, rgb(255, 0, 255), 0, LWA_COLORKEY);
        let settings = Settings::load();
        let zones = time::zones();
        let state = AppState {
            host,
            overlay,
            tracker: Tracker::start(),
            location: None,
            settings,
            zones,
            tick: 0,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            last_minute: u64::MAX,
            last_page: usize::MAX,
            redraw: true,
        };
        APP.with(|app| *app.borrow_mut() = Some(state));
        APP.with(|app| {
            if let Some(state) = app.borrow().as_ref() {
                add_tray_icon(state.host);
            }
        });
        SetTimer(host, 1, 250, None);
        update_overlay();

        if std::env::args().any(|arg| arg == "--settings") {
            open_settings(host);
        }
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(host);
        KillTimer(host, 1);
        DestroyWindow(overlay);
        APP.with(|app| *app.borrow_mut() = None);
    }
}
