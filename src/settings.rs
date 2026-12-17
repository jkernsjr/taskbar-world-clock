use crate::{taskbar::MAX_CLOCKS, time};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::{Foundation::ERROR_SUCCESS, System::Registry::*};

const KEY: &str = "Software\\WorldClock";
const VALUE: &str = "Config";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Clock {
    pub zone: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    pub clocks: Vec<Clock>,
    #[serde(default)]
    pub twelve_hour: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clocks: vec![Clock {
                zone: "@local".into(),
                label: "Local".into(),
            }],
            twelve_hour: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let Some(value) = read_registry() else {
            return Self::default();
        };
        if let Some(json) = value.strip_prefix("TASKBAR_WORLD_CLOCK_1\n")
            && let Ok(settings) = serde_json::from_str::<Self>(json)
            && valid(&settings)
        {
            return settings;
        }
        if let Some(json) = value.strip_prefix("WORLD_CLOCK_3\n")
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
            && let Some(clocks) = value.get("clocks").and_then(|value| value.as_array())
        {
            let clocks = clocks
                .iter()
                .filter(|clock| clock.get("tray").and_then(|v| v.as_bool()) == Some(true))
                .filter_map(|clock| {
                    Some(Clock {
                        zone: clock.get("zone")?.as_str()?.to_owned(),
                        label: clock.get("label")?.as_str()?.to_owned(),
                    })
                })
                .take(MAX_CLOCKS)
                .collect::<Vec<_>>();
            if !clocks.is_empty() {
                return Self {
                    clocks,
                    twelve_hour: value
                        .get("twelve")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(true),
                };
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        if !valid(self) {
            return Err("Clock settings are invalid.".into());
        }
        let value = format!(
            "TASKBAR_WORLD_CLOCK_1\n{}",
            serde_json::to_string(self).map_err(|error| error.to_string())?
        );
        write_registry(&value)
    }
}

fn valid(settings: &Settings) -> bool {
    !settings.clocks.is_empty()
        && settings.clocks.len() <= MAX_CLOCKS
        && settings.clocks.iter().all(|clock| {
            !clock.zone.is_empty()
                && clock.zone.len() <= 256
                && !clock.label.trim().is_empty()
                && clock.label.chars().count() <= 36
        })
}

fn read_registry() -> Option<String> {
    unsafe {
        let mut key = std::ptr::null_mut();
        let path = time::wide(KEY);
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let name = time::wide(VALUE);
        let mut size = 0u32;
        if RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) != ERROR_SUCCESS
            || !(2..=1_000_000).contains(&size)
        {
            RegCloseKey(key);
            return None;
        }
        let mut data = vec![0u16; size as usize / 2];
        let status = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        );
        RegCloseKey(key);
        (status == ERROR_SUCCESS).then(|| {
            String::from_utf16_lossy(
                &data[..data
                    .iter()
                    .position(|value| *value == 0)
                    .unwrap_or(data.len())],
            )
        })
    }
}

fn write_registry(value: &str) -> Result<(), String> {
    unsafe {
        let mut key = std::ptr::null_mut();
        let path = time::wide(KEY);
        let status = RegCreateKeyW(HKEY_CURRENT_USER, path.as_ptr(), &mut key);
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Could not open clock settings registry key ({status})."
            ));
        }
        let name = time::wide(VALUE);
        let data = time::wide(value);
        let status = RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        );
        RegCloseKey(key);
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("Could not save clock settings ({status})."))
        }
    }
}
