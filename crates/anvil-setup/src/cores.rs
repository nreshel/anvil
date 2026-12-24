//! How many of the processor's cores are its fast ones. Apple's chips and
//! Intel's since the 12th generation have two kinds. llama.cpp's threads wait
//! for each other at every step, so a thread on a slow core holds up the
//! others: the model goes faster on the fast cores alone.
//!
//! llama.cpp leaves the slow ones out by itself only on Linux. On macOS, iOS
//! and Windows it counts every core, so Anvil says how many to use there.

/// The cores of the fastest kind, if the processor has more than one kind.
/// None where all are alike, or where it can't be told: llama.cpp chooses then.
pub fn performance_cores() -> Option<u32> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::performance_cores();
    #[cfg(windows)]
    return windows::performance_cores();
    #[cfg(not(any(target_os = "macos", target_os = "ios", windows)))]
    None
}

/// llama.cpp's `--threads` for this computer, unless `extra_args` (yours, or
/// setup's) already says how many.
pub fn threads_argument(extra_args: &str, cores: Option<u32>) -> Option<[String; 2]> {
    let yours = extra_args
        .split_whitespace()
        .any(|word| matches!(word, "-t" | "--threads") || word.starts_with("--threads="));
    let cores = cores.filter(|_| !yours)?;
    Some(["--threads".into(), cores.to_string()])
}

/// Of cores by their efficiency class (higher is faster, as Windows numbers
/// them), how many are of the fastest kind. None if all are of one kind.
#[cfg_attr(not(windows), allow(dead_code))]
fn fastest(classes: &[u8]) -> Option<u32> {
    let top = *classes.iter().max()?;
    let fast = classes.iter().filter(|class| **class == top).count();
    (fast < classes.len()).then(|| u32::try_from(fast).unwrap_or(u32::MAX))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple {
    use std::ffi::{CStr, c_char, c_int, c_void};

    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            old_len: *mut usize,
            new: *mut c_void,
            new_len: usize,
        ) -> c_int;
    }

    /// A number the system tells, such as `hw.nperflevels`.
    fn number(name: &CStr) -> Option<u32> {
        let mut value: i32 = 0;
        let mut len = std::mem::size_of::<i32>();
        // SAFETY: the name ends in a NUL, and `value` has room for the int the
        // system writes; `len` says so.
        let status = unsafe {
            sysctlbyname(
                name.as_ptr(),
                (&raw mut value).cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0 && len == std::mem::size_of::<i32>())
            .then(|| u32::try_from(value).ok())
            .flatten()
    }

    /// Level 0 is the fastest kind.
    pub(super) fn performance_cores() -> Option<u32> {
        if number(c"hw.nperflevels")? < 2 {
            return None;
        }
        number(c"hw.perflevel0.physicalcpu").filter(|cores| *cores > 0)
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    /// `RelationProcessorCore`: one record per core.
    const PROCESSOR_CORE: u32 = 0;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLogicalProcessorInformationEx(
            relationship: u32,
            buffer: *mut c_void,
            length: *mut u32,
        ) -> i32;
    }

    pub(super) fn performance_cores() -> Option<u32> {
        let mut length = 0u32;
        // SAFETY: with no buffer it only says how long one must be.
        unsafe {
            GetLogicalProcessorInformationEx(PROCESSOR_CORE, std::ptr::null_mut(), &raw mut length)
        };
        if length == 0 {
            return None;
        }
        let mut buffer = vec![0u8; length as usize];
        // SAFETY: `buffer` is `length` bytes long.
        let done = unsafe {
            GetLogicalProcessorInformationEx(
                PROCESSOR_CORE,
                buffer.as_mut_ptr().cast(),
                &raw mut length,
            )
        };
        if done == 0 {
            return None;
        }
        super::fastest(&classes(&buffer[..length as usize]))
    }

    /// Each core's efficiency class, from the records: a relationship and a
    /// size (4 bytes each), then the core's flags and its class.
    pub(super) fn classes(buffer: &[u8]) -> Vec<u8> {
        let mut classes = Vec::new();
        let mut at = 0;
        while let Some(record) = buffer.get(at..at + 10) {
            let size = u32::from_le_bytes([record[4], record[5], record[6], record[7]]) as usize;
            if size == 0 {
                break;
            }
            if u32::from_le_bytes([record[0], record[1], record[2], record[3]]) == PROCESSOR_CORE {
                classes.push(record[9]);
            }
            at += size;
        }
        classes
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_a_processor_with_two_kinds_of_core_has_performance_cores() {
        // An Intel Core i7-12700: 8 fast cores and 4 efficient ones.
        let mut classes = vec![1; 8];
        classes.extend([0; 4]);
        assert_eq!(fastest(&classes), Some(8));
        assert_eq!(fastest(&[0; 8]), None);
        assert_eq!(fastest(&[]), None);
    }

    #[test]
    fn your_own_thread_count_is_left_alone() {
        let threads = |extra: &str| threads_argument(extra, Some(6)).map(|args| args.join(" "));
        assert_eq!(threads("--metrics").as_deref(), Some("--threads 6"));
        assert_eq!(threads("-t 4 --metrics"), None);
        assert_eq!(threads("--threads 4"), None);
        assert_eq!(threads("--threads=4"), None);
        // "--threads-batch" alone isn't the thread count.
        assert!(threads("--threads-batch 8").is_some());
        assert_eq!(threads_argument("", None), None);
    }

    /// What this computer says. On a Mac with Apple's chip, or a hybrid Intel
    /// processor on Windows, there are fewer than all of its cores.
    #[test]
    fn this_computer_says_how_many_fast_cores_it_has() {
        let all = std::thread::available_parallelism().unwrap().get() as u32;
        if let Some(fast) = performance_cores() {
            assert!(fast > 0 && fast < all, "{fast} of {all}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_records_are_read_core_by_core() {
        // Two records of 48 bytes: a fast core, then an efficient one.
        let mut buffer = Vec::new();
        for class in [1u8, 0] {
            let mut record = vec![0u8; 48];
            record[4] = 48;
            record[9] = class;
            buffer.extend(record);
        }
        assert_eq!(windows::classes(&buffer), [1, 0]);
    }
}
