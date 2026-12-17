use std::{mem::zeroed, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, SYSTEMTIME},
    System::{
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        SystemInformation::GetSystemTime,
        Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
            SystemTimeToTzSpecificLocalTimeEx,
        },
    },
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn unw(v: &[u16]) -> String {
    String::from_utf16_lossy(&v[..v.iter().position(|c| *c == 0).unwrap_or(v.len())])
}

#[derive(Clone)]
pub struct Zone {
    pub key: String,
    pub display: String,
    info: Option<DYNAMIC_TIME_ZONE_INFORMATION>,
}

pub fn zones() -> Vec<Zone> {
    let mut result = vec![Zone {
        key: "@local".into(),
        display: "Local — follow Windows time zone".into(),
        info: None,
    }];
    unsafe {
        for index in 0..1024 {
            let mut info: DYNAMIC_TIME_ZONE_INFORMATION = zeroed();
            if EnumDynamicTimeZoneInformation(index, &mut info) != ERROR_SUCCESS {
                break;
            }
            let key = unw(&info.TimeZoneKeyName);
            let path = wide(&format!(
                "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"
            ));
            let mut buf = [0u16; 512];
            let mut size = std::mem::size_of_val(&buf) as u32;
            let status = RegGetValueW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                wide("Display").as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            );
            let display = if status == ERROR_SUCCESS {
                unw(&buf)
            } else {
                key.clone()
            };
            result.push(Zone {
                key,
                display,
                info: Some(info),
            });
        }
    }
    result[1..].sort_by_key(|zone| {
        (
            zone.info.as_ref().map_or(0, |info| -info.Bias),
            zone.display.clone(),
        )
    });
    result
}

pub fn utc_now() -> SYSTEMTIME {
    unsafe {
        let mut value = zeroed();
        GetSystemTime(&mut value);
        value
    }
}

pub fn convert(zone: &Zone, utc: &SYSTEMTIME) -> Option<SYSTEMTIME> {
    unsafe {
        let mut local = zeroed();
        let info = zone
            .info
            .as_ref()
            .map_or(std::ptr::null(), |value| value as *const _);
        (SystemTimeToTzSpecificLocalTimeEx(info, utc, &mut local) != 0).then_some(local)
    }
}

pub fn clock(time: &SYSTEMTIME, twelve_hour: bool) -> String {
    let hour = if twelve_hour {
        match time.wHour % 12 {
            0 => 12,
            hour => hour,
        }
    } else {
        time.wHour
    };
    if twelve_hour {
        format!(
            "{hour}:{:02} {}",
            time.wMinute,
            if time.wHour < 12 { "AM" } else { "PM" }
        )
    } else {
        format!("{hour:02}:{:02}", time.wMinute)
    }
}
