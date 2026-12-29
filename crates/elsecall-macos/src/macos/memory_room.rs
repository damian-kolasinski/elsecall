//! Memory available to new work, from the kernel's host VM statistics.
use super::sysctl;
use elsecall_contract::inspection::MemoryRoom;
use std::sync::OnceLock;

struct Pages {
    free: u32,
    inactive: u32,
    purgeable: u32,
}

impl Pages {
    /// XNU's vm_statistics.h includes speculative pages in free_count. The
    /// compressor occupies separate pages, so subtracting it charges it twice.
    /// vm_object_purgable_control counts unwired resident pages of volatile
    /// objects regardless of their active/inactive queue. HOST_VM_INFO64 gives
    /// no intersection, so assume maximum overlap and count only the excess
    /// purgeable pages. This can undercount active purgeable pages.
    fn available_bytes(self, page_size: u64, total_bytes: u64) -> u64 {
        let pages = u64::from(self.free) + u64::from(self.inactive.max(self.purgeable));
        pages.saturating_mul(page_size).min(total_bytes)
    }
}

fn host_pages() -> Option<Pages> {
    // Keep one host send right for the process instead of acquiring one per sample.
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    #[allow(deprecated)] // libc points to mach2 for this one binding.
    // SAFETY: mach_host_self takes no arguments and returns our host port.
    let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
    // SAFETY: vm_statistics64 contains only integer counters. Zero any fields
    // beyond the revision supported by the running kernel.
    let mut stats = unsafe { std::mem::zeroed::<libc::vm_statistics64>() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: the flavor matches the writable stats buffer. The count is its
    // capacity in Mach integer units and the counters used here date to rev0.
    let status = unsafe {
        libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&raw mut stats).cast(),
            &mut count,
        )
    };
    (status == libc::KERN_SUCCESS).then_some(Pages {
        free: stats.free_count,
        inactive: stats.inactive_count,
        purgeable: stats.purgeable_count,
    })
}

pub(super) fn read() -> Option<MemoryRoom> {
    let total_bytes = u64::try_from(sysctl::integer(c"hw.memsize")?).ok()?;
    let page_size = u64::try_from(sysctl::integer(c"hw.pagesize")?).ok()?;
    if total_bytes == 0 || page_size == 0 {
        return None;
    }
    Some(MemoryRoom {
        total_bytes,
        available_bytes: host_pages()?.available_bytes(page_size, total_bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn counts_speculative_once_and_does_not_subtract_the_compressor() {
        // vm_stat on a 64 GiB Mac with 750,603 pages occupied by the compressor.
        let pages = Pages {
            free: 240_262 + 37_239, // vm_stat separates speculative pages.
            inactive: 1_243_754,
            purgeable: 103_241,
        };
        assert_eq!(pages.available_bytes(16_384, 64 << 30), 24_924_241_920);
    }

    #[test]
    fn only_purgeable_pages_beyond_the_inactive_count_add_room() {
        let pages = Pages {
            free: 2,
            inactive: 5,
            purgeable: 8,
        };
        assert_eq!(pages.available_bytes(4096, 20 * 4096), 10 * 4096);
    }

    #[test]
    fn caps_room_at_physical_memory() {
        let pages = Pages {
            free: 4,
            inactive: 8,
            purgeable: 2,
        };
        assert_eq!(pages.available_bytes(4096, 10 * 4096), 10 * 4096);
    }

    #[test]
    fn available_memory_agrees_with_vm_stat() {
        // Other work can take or release memory while vm_stat starts, so one
        // comparison can miss. A wrong count of pages misses every time.
        let misses: Vec<_> = (0..5).map_while(|_| compare_with_vm_stat().err()).collect();
        assert!(misses.len() < 5, "{}", misses.join("\n"));
    }

    /// Reads the room just before and after vm_stat, whose figure must lie between.
    fn compare_with_vm_stat() -> Result<(), String> {
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        let room = read().unwrap();
        let before = room.available_bytes;
        let output = Command::new("/usr/bin/vm_stat").output().unwrap();
        let after = read().unwrap().available_bytes;
        assert!(output.status.success());
        let report = String::from_utf8(output.stdout).unwrap();
        let page_size: u64 = report
            .split_once("page size of ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let pages = |label: &str| -> u64 {
            report
                .lines()
                .find_map(|line| line.strip_prefix(label))
                .unwrap()
                .trim()
                .trim_end_matches('.')
                .parse()
                .unwrap()
        };
        let free = pages("Pages free:") + pages("Pages speculative:");
        let reclaimable = pages("Pages inactive:").max(pages("Pages purgeable:"));
        let expected = ((free + reclaimable) * page_size).min(system.total_memory());
        assert_eq!(room.total_bytes, system.total_memory());
        if free > 0 {
            assert!(room.available_bytes > 0);
        }
        let tolerance = room.total_bytes / 100;
        let lower = before.min(after).saturating_sub(tolerance);
        let upper = before.max(after) + tolerance;
        if (lower..=upper).contains(&expected) {
            return Ok(());
        }
        Err(format!(
            "sysinfo={} before={before} after={after} vm_stat={expected}\n{report}",
            system.available_memory()
        ))
    }
}
