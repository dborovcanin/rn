//! Brings the daemon's own memory back from swap before the window opens.
//! A daemon idle for long is swapped out, and drawing the window would then
//! read it back one page fault at a time; asked for at once, the kernel reads
//! it in batches.

use std::fs::read_to_string;
use std::time::Duration;

/// Avoid even reading /proc on quick reopens.
const MIN_IDLE: Duration = Duration::from_secs(60);

/// Less than this in swap is left to ordinary page faults.
const WORTH_KIB: u64 = 1024;

/// Starts reading swapped memory back, without waiting for it: drawing goes on
/// meanwhile and waits only for the pages it needs. Waiting for all of them
/// (`MADV_POPULATE_READ`) measured slower, far more so with memory short.
pub fn run(idle: Duration) {
    if idle < MIN_IDLE || swapped_kib() < WORTH_KIB {
        return;
    }
    let maps = read_to_string("/proc/self/maps").unwrap_or_default();
    for (start, end) in maps.lines().filter_map(own_memory) {
        // SAFETY: this only starts reading pages in and changes no contents;
        // a range unmapped meanwhile is an error, ignored.
        unsafe { libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_WILLNEED) };
    }
}

fn swapped_kib() -> u64 {
    parse_swap(&read_to_string("/proc/self/status").unwrap_or_default())
}

fn parse_swap(status: &str) -> u64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmSwap:"))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// The range of a line of `/proc/self/maps` that can be in swap and the window
/// needs: writable memory, which is the heap, the libraries' variables and,
/// shared with the compositor and not counted in `VmSwap`, the window's pixels.
/// The file index is mapped read-only, so it is left out.
fn own_memory(line: &str) -> Option<(usize, usize)> {
    let mut fields = line.split_ascii_whitespace();
    let (start, end) = fields.next()?.split_once('-')?;
    let access = fields.next()?;
    if !access.starts_with("rw") {
        return None;
    }
    Some((
        usize::from_str_radix(start, 16).ok()?,
        usize::from_str_radix(end, 16).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_swapped_size() {
        assert_eq!(parse_swap("VmRSS:\t  90 kB\nVmSwap:\t   13108 kB\n"), 13108);
        assert_eq!(parse_swap("VmRSS:\t  90 kB\n"), 0);
    }

    #[test]
    fn takes_only_writable_memory() {
        let heap = "5591d8a43000-5591d9a43000 rw-p 00000000 00:00 0      [heap]";
        assert_eq!(own_memory(heap), Some((0x5591d8a43000, 0x5591d9a43000)));
        let pixels = "7f00-8f00 rw-s 00000000 00:01 42 /memfd:gdk-wayland (deleted)";
        assert_eq!(own_memory(pixels), Some((0x7f00, 0x8f00)));
        for line in [
            "7f00-8f00 r-xp 00000000 00:00 0 [vdso]",
            "7f00-8f00 ---p 00000000 00:00 0",
            "7f00-8f00 r--s 00000000 103:02 99 /home/me/.cache/rn/files.idx",
            "7f00-8f00 r--p 00001000 103:02 1234 /usr/lib/libgtk-4.so.1",
            "",
        ] {
            assert_eq!(own_memory(line), None, "{line}");
        }
    }

    #[test]
    fn leaves_memory_as_it_was() {
        let kept = vec![7u8; 1 << 20];
        run(MIN_IDLE);
        assert!(kept.iter().all(|b| *b == 7));
    }
}
