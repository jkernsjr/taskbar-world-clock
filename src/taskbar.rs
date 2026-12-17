use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};
#[cfg(windows)]
use windows::Win32::{
    Foundation::HWND as WinHwnd,
    System::Com::*,
    UI::Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Descendants},
};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

pub const MAX_CLOCKS: usize = 12;

#[derive(Clone, Copy)]
pub struct Location {
    pub bar: RECT,
    pub tray: RECT,
    pub buttons_end: i32,
    pub foreground: u32,
}

impl Location {
    pub fn vertical(self) -> bool {
        self.bar.bottom - self.bar.top > self.bar.right - self.bar.left
    }
}

pub fn same_rect(a: RECT, b: RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

pub struct Tracker {
    pub rx: Receiver<Option<Location>>,
    stop: Arc<AtomicBool>,
}

impl Tracker {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        thread::spawn(move || {
            #[cfg(windows)]
            run_tracker(tx, stopping);
            #[cfg(not(windows))]
            {
                let _ = tx.send(None);
                while !stopping.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self { rx, stop }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
fn same_location(a: Location, b: Location) -> bool {
    same_rect(a.bar, b.bar)
        && same_rect(a.tray, b.tray)
        && a.buttons_end == b.buttons_end
        && a.foreground == b.foreground
}

pub unsafe fn native_bar() -> Option<(HWND, RECT)> {
    unsafe {
        let hwnd = FindWindowW(windows_sys::w!("Shell_TrayWnd"), std::ptr::null());
        let mut bounds: RECT = std::mem::zeroed();
        if hwnd.is_null()
            || IsWindowVisible(hwnd) == 0
            || GetWindowRect(hwnd, &mut bounds) == 0
            || bounds.right <= bounds.left
            || bounds.bottom <= bounds.top
        {
            None
        } else {
            Some((hwnd, bounds))
        }
    }
}

#[derive(Default)]
#[cfg(windows)]
struct Geometry {
    bar: RECT,
    tray: Option<RECT>,
    buttons_end: i32,
    saw_buttons: bool,
}

#[cfg(windows)]
impl Geometry {
    fn new(bar: RECT) -> Self {
        Self {
            bar,
            tray: None,
            buttons_end: if bar.bottom - bar.top > bar.right - bar.left {
                bar.top
            } else {
                bar.left
            },
            saw_buttons: false,
        }
    }

    fn observe(&mut self, id: &str, class: &str, rect: RECT) {
        if rect.right <= rect.left
            || rect.bottom <= rect.top
            || rect.bottom <= self.bar.top
            || rect.top >= self.bar.bottom
            || rect.right <= self.bar.left
            || rect.left >= self.bar.right
        {
            return;
        }
        if class.contains("TaskListButton")
            || matches!(
                id,
                "startbutton" | "searchbutton" | "taskviewbutton" | "widgetsbutton"
            )
        {
            let end = if self.bar.bottom - self.bar.top > self.bar.right - self.bar.left {
                rect.bottom.min(self.bar.bottom)
            } else {
                rect.right.min(self.bar.right)
            };
            self.buttons_end = self.buttons_end.max(end);
            self.saw_buttons = true;
        }
        if class == "TrayNotifyWnd"
            || class.starts_with("SystemTray.")
            || id.starts_with("systemtray")
        {
            let clipped = RECT {
                left: rect.left.max(self.bar.left),
                top: rect.top.max(self.bar.top),
                right: rect.right.min(self.bar.right),
                bottom: rect.bottom.min(self.bar.bottom),
            };
            if clipped.right > clipped.left && clipped.bottom > clipped.top {
                self.tray = Some(self.tray.map_or(clipped, |old| RECT {
                    left: old.left.min(clipped.left),
                    top: old.top.min(clipped.top),
                    right: old.right.max(clipped.right),
                    bottom: old.bottom.max(clipped.bottom),
                }));
            }
        }
    }
}

#[cfg(windows)]
fn run_tracker(tx: mpsc::Sender<Option<Location>>, stopping: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: Option<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let mut previous: Option<Location> = None;
        let mut misses = 0u8;
        while !stopping.load(Ordering::Relaxed) {
            let observed = locate(automation.as_ref());
            if let Some(location) = observed {
                misses = 0;
                if previous.is_none_or(|old| !same_location(old, location)) {
                    previous = Some(location);
                    let _ = tx.send(Some(location));
                }
            } else {
                misses = misses.saturating_add(1);
                if misses >= 3 && previous.is_some() {
                    previous = None;
                    let _ = tx.send(None);
                }
            }
            for _ in 0..10 {
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        drop(automation);
        CoUninitialize();
    }
}

#[cfg(windows)]
unsafe fn locate(automation: Option<&IUIAutomation>) -> Option<Location> {
    unsafe {
        let (bar, bounds) = native_bar()?;
        let tray_window = FindWindowExW(
            bar,
            std::ptr::null_mut(),
            windows_sys::w!("TrayNotifyWnd"),
            std::ptr::null(),
        );
        let vertical = bounds.bottom - bounds.top > bounds.right - bounds.left;
        let mut native_tray = if vertical {
            RECT {
                left: bounds.left,
                top: bounds.bottom,
                right: bounds.right,
                bottom: bounds.bottom,
            }
        } else {
            RECT {
                left: bounds.right,
                top: bounds.top,
                right: bounds.right,
                bottom: bounds.bottom,
            }
        };
        if !tray_window.is_null() && IsWindowVisible(tray_window) != 0 {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(tray_window, &mut r) != 0 {
                r.left = r.left.max(bounds.left);
                r.top = r.top.max(bounds.top);
                r.right = r.right.min(bounds.right);
                r.bottom = r.bottom.min(bounds.bottom);
                if r.right > r.left && r.bottom > r.top {
                    native_tray = r;
                }
            }
        }
        let automation = automation?;
        let root = automation.ElementFromHandle(WinHwnd(bar)).ok()?;
        let elements = root
            .FindAll(
                TreeScope_Descendants,
                &automation.CreateTrueCondition().ok()?,
            )
            .ok()?;
        let mut geometry = Geometry::new(bounds);
        for index in 0..elements.Length().ok()?.min(512) {
            let Ok(element) = elements.GetElement(index) else {
                continue;
            };
            if element
                .CurrentIsOffscreen()
                .is_ok_and(|offscreen| offscreen.as_bool())
            {
                continue;
            }
            let id = element
                .CurrentAutomationId()
                .map(|value| value.to_string())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let class = element
                .CurrentClassName()
                .map(|value| value.to_string())
                .unwrap_or_default();
            let Ok(rect) = element.CurrentBoundingRectangle() else {
                continue;
            };
            geometry.observe(
                &id,
                &class,
                RECT {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                },
            );
        }
        if !geometry.saw_buttons || !same_rect(bounds, native_bar()?.1) {
            return None;
        }
        let mut foreground = 0xf5f5f5u32;
        use windows_sys::Win32::System::Registry::*;
        let mut value = 0u32;
        let mut size = 4;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows_sys::w!("SystemUsesLightTheme"),
            RRF_RT_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        ) == ERROR_SUCCESS
            && value != 0
        {
            foreground = 0x181818;
        }
        let tray = geometry.tray.map_or(native_tray, |found| RECT {
            left: found.left.min(native_tray.left),
            top: found.top.min(native_tray.top),
            right: found.right.max(native_tray.right),
            bottom: found.bottom.max(native_tray.bottom),
        });
        Some(Location {
            bar: bounds,
            tray,
            buttons_end: geometry.buttons_end,
            foreground,
        })
    }
}

pub fn lane(
    location: Location,
    count: usize,
    dpi: u32,
    hide_when_crowded: bool,
) -> Option<(RECT, usize)> {
    let scale = |value: i32| ((value as i64 * dpi as i64 + 48) / 96) as i32;
    let vertical = location.vertical();
    let end = if vertical {
        location.tray.top
    } else {
        location.tray.left
    } - scale(8);
    let start = if hide_when_crowded {
        location.buttons_end
    } else if vertical {
        location.bar.top
    } else {
        location.bar.left
    };
    let free = (end - start - scale(12)).max(0);
    let minimum = count.min(3);
    let minimum_slot = scale(if vertical { 40 } else { 58 });
    if minimum == 0 || free < minimum_slot * minimum as i32 {
        return None;
    }
    let slots = count.min((free / minimum_slot) as usize);
    let slot = scale(if vertical { 48 } else { 84 }).min(free / slots as i32);
    Some((
        if vertical {
            RECT {
                left: location.bar.left,
                top: end - slot * slots as i32,
                right: location.bar.right,
                bottom: end,
            }
        } else {
            RECT {
                left: end - slot * slots as i32,
                top: location.bar.top,
                right: end,
                bottom: location.bar.bottom,
            }
        },
        slots,
    ))
}

pub unsafe fn attach_overlay_owner(overlay: HWND, owner: HWND) -> bool {
    unsafe {
        if IsWindow(overlay) == 0 || IsWindow(owner) == 0 {
            return false;
        }
        if GetWindow(overlay, GW_OWNER) != owner {
            SetWindowLongPtrW(overlay, GWLP_HWNDPARENT, owner as isize);
        }
        GetWindow(overlay, GW_OWNER) == owner
    }
}
