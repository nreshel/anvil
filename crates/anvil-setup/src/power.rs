//! Whether a laptop runs on its battery. A model's reply keeps the processor
//! and the GPU busy, and its thinking is most of the reply: on battery, Anvil
//! asks for as little thinking as the model allows (see `thinking::least`).

/// A laptop on its battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// How full it is, if the system says.
    pub percent: Option<u8>,
    /// Low Power Mode (macOS) or Battery saver (Windows) is on.
    pub saver: bool,
}

/// The battery, if this computer runs on it now. None on mains power, on a
/// computer without one, or where it can't be told.
pub fn on_battery() -> Option<Battery> {
    #[cfg(target_os = "macos")]
    return mac::on_battery();
    #[cfg(windows)]
    return windows::on_battery();
    #[cfg(target_os = "linux")]
    return linux::on_battery(std::path::Path::new("/sys/class/power_supply"));
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    None
}

/// From `pmset -g batt`, and the `lowpowermode` line of `pmset -g`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn from_pmset(batt: &str, settings: &str) -> Option<Battery> {
    if !batt.contains("'Battery Power'") {
        return None;
    }
    // " -InternalBattery-0 (id=4653155)	54%; discharging; 3:12 remaining"
    let percent = batt
        .split(['\t', ' '])
        .find_map(|word| word.strip_suffix("%;")?.parse().ok());
    let saver = settings.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("lowpowermode") && words.next() == Some("1")
    });
    Some(Battery { percent, saver })
}

#[cfg(target_os = "macos")]
mod mac {
    use std::process::Command;

    fn pmset(args: &[&str]) -> Option<String> {
        let output = Command::new("/usr/bin/pmset").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub(super) fn on_battery() -> Option<super::Battery> {
        let batt = pmset(&["-g", "batt"])?;
        if !batt.contains("'Battery Power'") {
            return None;
        }
        super::from_pmset(&batt, &pmset(&["-g"]).unwrap_or_default())
    }
}

#[cfg(windows)]
mod windows {
    /// `SYSTEM_POWER_STATUS`.
    #[repr(C)]
    #[derive(Default)]
    struct PowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut PowerStatus) -> i32;
    }

    pub(super) fn on_battery() -> Option<super::Battery> {
        let mut status = PowerStatus::default();
        // SAFETY: the system fills in the struct it points to.
        if unsafe { GetSystemPowerStatus(&raw mut status) } == 0 {
            return None;
        }
        // 0: on battery (1 on mains, 255 unknown). Flag 128: no battery.
        if status.ac_line_status != 0 || status.battery_flag & 128 != 0 {
            return None;
        }
        Some(super::Battery {
            percent: (status.battery_life_percent <= 100).then_some(status.battery_life_percent),
            saver: status.system_status_flag & 1 != 0,
        })
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::path::Path;

    /// A battery that's discharging, among the system's power supplies.
    pub(super) fn on_battery(supplies: &Path) -> Option<super::Battery> {
        let read = |path: &Path| std::fs::read_to_string(path).ok();
        let supplies = std::fs::read_dir(supplies).ok()?;
        supplies.flatten().find_map(|supply| {
            let path = supply.path();
            let kind = read(&path.join("type"))?;
            let status = read(&path.join("status"))?;
            if kind.trim() != "Battery" || status.trim() != "Discharging" {
                return None;
            }
            let percent = read(&path.join("capacity")).and_then(|text| text.trim().parse().ok());
            Some(super::Battery {
                percent,
                saver: false,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ON_BATTERY: &str = "Now drawing from 'Battery Power'\n \
        -InternalBattery-0 (id=4653155)\t54%; discharging; 3:12 remaining present: true\n";
    const PLUGGED: &str = "Now drawing from 'AC Power'\n \
        -InternalBattery-0 (id=4653155)\t100%; charged; 0:00 remaining present: true\n";

    #[test]
    fn a_mac_says_when_it_runs_on_its_battery() {
        let settings = " displaysleep         10\n lowpowermode         1\n";
        assert_eq!(
            from_pmset(ON_BATTERY, settings),
            Some(Battery {
                percent: Some(54),
                saver: true
            })
        );
        assert!(!from_pmset(ON_BATTERY, "").unwrap().saver);
        assert_eq!(from_pmset(PLUGGED, settings), None);
        // A Mac without a battery.
        assert_eq!(from_pmset("Now drawing from 'AC Power'\n", ""), None);
    }

    #[test]
    fn linux_finds_a_discharging_battery_among_its_power_supplies() {
        let dir = tempfile::tempdir().unwrap();
        let supply = |name: &str, files: &[(&str, &str)]| {
            let folder = dir.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            for (file, text) in files {
                std::fs::write(folder.join(file), format!("{text}\n")).unwrap();
            }
        };
        supply("AC", &[("type", "Mains"), ("online", "1")]);
        supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Charging"),
                ("capacity", "80"),
            ],
        );
        assert_eq!(linux::on_battery(dir.path()), None);
        supply("BAT0", &[("status", "Discharging")]);
        assert_eq!(
            linux::on_battery(dir.path()),
            Some(Battery {
                percent: Some(80),
                saver: false
            })
        );
        assert_eq!(linux::on_battery(&dir.path().join("missing")), None);
    }
}
