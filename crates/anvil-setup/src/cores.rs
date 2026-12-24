//! The processor's cores, and how many llama.cpp should use.
//!
//! Newer processors have two kinds of core: performance cores and slower,
//! smaller efficiency cores (Apple's chips, Intel's 12th generation and
//! later). llama.cpp's threads wait for each other at every step, so one
//! thread on an efficiency core holds up all the others. Using only the
//! performance cores is faster.
//!
//! llama.cpp already does this on a Mac and on Linux. On Windows it counts
//! every core, so this is where Anvil makes the difference. Anvil passes
//! `--threads` on every system all the same, so the Tuning panel shows the
//! number that's actually used.

use std::sync::OnceLock;

/// The processor's physical cores, by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cores {
    pub performance: u32,
    /// 0 on a processor with one kind of core.
    pub efficiency: u32,
}

impl Cores {
    /// True if some cores are efficiency cores.
    pub fn hybrid(&self) -> bool {
        self.efficiency > 0 && self.performance > 0
    }

    /// llama.cpp's `--threads`: the performance cores, on a processor with
    /// both kinds. `None` otherwise, where llama.cpp's own count is right.
    pub fn threads(&self) -> Option<u32> {
        self.hybrid().then_some(self.performance)
    }

    /// "8 performance cores of 14".
    pub fn describe(&self) -> String {
        let total = self.performance + self.efficiency;
        if self.hybrid() {
            format!("{} performance cores of {total}", self.performance)
        } else {
            format!("{total} cores, all the same kind")
        }
    }
}

/// This computer's cores, read once. `None` where they can't be told apart.
pub fn here() -> Option<Cores> {
    static CORES: OnceLock<Option<Cores>> = OnceLock::new();
    *CORES.get_or_init(read)
}

#[cfg(target_os = "macos")]
fn read() -> Option<Cores> {
    // `hw.perflevel0` is the fastest kind of core, `hw.perflevel1` the next.
    // An Intel Mac has no perflevels: one kind.
    let performance = sysctl("hw.perflevel0.physicalcpu").or_else(|| sysctl("hw.physicalcpu"))?;
    let efficiency = if sysctl("hw.nperflevels").unwrap_or(1) > 1 {
        sysctl("hw.perflevel1.physicalcpu").unwrap_or(0)
    } else {
        0
    };
    Some(Cores {
        performance,
        efficiency,
    })
}

#[cfg(target_os = "macos")]
fn sysctl(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: `name` is a C string, and `value` is as large as `size` says.
    let failed = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::from_mut(&mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if failed != 0 {
        return None;
    }
    u32::try_from(value).ok().filter(|&n| n > 0)
}

#[cfg(windows)]
fn read() -> Option<Cores> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    let mut size = 0u32;
    // SAFETY: with no buffer, it only says how large one must be.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut size)
    };
    if size == 0 {
        return None;
    }
    // u64s, for the records' alignment.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let start = buffer
        .as_mut_ptr()
        .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    // SAFETY: the buffer is at least `size` bytes, and aligned for the records.
    let ok = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, start, &mut size) };
    if ok == 0 {
        return None;
    }
    // One record per physical core, each `Size` bytes long. A larger
    // EfficiencyClass is a faster core; all 0 on a processor with one kind.
    let mut classes = Vec::new();
    let mut offset = 0usize;
    let bytes = buffer.as_ptr().cast::<u8>();
    while offset < size as usize {
        // SAFETY: `offset` is the start of a record the call wrote, inside
        // the buffer; `read_unaligned` doesn't need it aligned.
        let record = unsafe {
            bytes
                .add(offset)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()
                .read_unaligned()
        };
        if record.Size == 0 {
            break;
        }
        if record.Relationship == RelationProcessorCore {
            // SAFETY: a RelationProcessorCore record holds a Processor.
            classes.push(unsafe { record.Anonymous.Processor.EfficiencyClass });
        }
        offset += record.Size as usize;
    }
    from_classes(&classes)
}

#[cfg(target_os = "linux")]
fn read() -> Option<Cores> {
    use std::path::Path;
    let all = Path::new("/sys/devices/system/cpu");
    // Intel's hybrid processors name each kind: `cpu_core` and `cpu_atom`.
    let kind = |name: &str| {
        let list =
            std::fs::read_to_string(Path::new("/sys/devices").join(name).join("cpus")).ok()?;
        Some(physical(all, &cpu_list(&list)))
    };
    if let Some(performance) = kind("cpu_core") {
        return Some(Cores {
            performance,
            efficiency: kind("cpu_atom").unwrap_or(0),
        });
    }
    let online = std::fs::read_to_string(all.join("online")).ok()?;
    Some(Cores {
        performance: physical(all, &cpu_list(&online)),
        efficiency: 0,
    })
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn read() -> Option<Cores> {
    None
}

/// Cores from Windows' efficiency class of each: the highest class is the
/// performance cores.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn from_classes(classes: &[u8]) -> Option<Cores> {
    let fastest = *classes.iter().max()?;
    let count = |fast: bool| {
        let n = classes.iter().filter(|&&c| (c == fastest) == fast).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    Some(Cores {
        performance: count(true),
        efficiency: count(false),
    })
}

/// "0-3,8,10-11" → [0, 1, 2, 3, 8, 10, 11].
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn cpu_list(text: &str) -> Vec<u32> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',').filter(|part| !part.is_empty()) {
        match part.split_once('-') {
            Some((from, to)) => {
                if let (Ok(from), Ok(to)) = (from.parse::<u32>(), to.parse::<u32>()) {
                    cpus.extend(from..=to);
                }
            }
            None => cpus.extend(part.parse::<u32>().ok()),
        }
    }
    cpus
}

/// Physical cores among `cpus`: two threads of one core (hyperthreading) share
/// its package and core id. A cpu without a core id counts on its own.
#[cfg(target_os = "linux")]
fn physical(all: &std::path::Path, cpus: &[u32]) -> u32 {
    let mut cores = std::collections::HashSet::new();
    for cpu in cpus {
        let topology = all.join(format!("cpu{cpu}/topology"));
        let read = |name: &str| std::fs::read_to_string(topology.join(name)).ok();
        cores.insert(match read("core_id") {
            Some(core) => (read("physical_package_id"), Some(core), None),
            None => (None, None, Some(*cpu)),
        });
    }
    u32::try_from(cores.len()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_processor_with_both_kinds_gets_a_thread_count() {
        let hybrid = Cores {
            performance: 6,
            efficiency: 8,
        };
        assert_eq!(hybrid.threads(), Some(6));
        assert_eq!(hybrid.describe(), "6 performance cores of 14");
        let plain = Cores {
            performance: 8,
            efficiency: 0,
        };
        assert_eq!(plain.threads(), None);
        assert_eq!(plain.describe(), "8 cores, all the same kind");
    }

    #[test]
    fn windows_classes_tell_the_kinds_apart() {
        // An i7-12700: 8 performance cores (class 1) and 4 efficiency (0).
        let mut classes = vec![1u8; 8];
        classes.extend([0; 4]);
        assert_eq!(
            from_classes(&classes),
            Some(Cores {
                performance: 8,
                efficiency: 4
            })
        );
        // One kind: all 0.
        assert_eq!(
            from_classes(&[0; 6]),
            Some(Cores {
                performance: 6,
                efficiency: 0
            })
        );
        assert_eq!(from_classes(&[]), None);
    }

    #[test]
    fn linux_cpu_lists_are_read() {
        assert_eq!(cpu_list("0-3,8,10-11\n"), [0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(cpu_list("5"), [5]);
        assert!(cpu_list("").is_empty());
    }

    #[test]
    fn this_computer_has_cores() {
        if let Some(cores) = here() {
            assert!(cores.performance > 0, "{cores:?}");
        }
    }
}
