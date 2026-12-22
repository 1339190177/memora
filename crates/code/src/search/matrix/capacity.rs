//! A per-reader ceiling, not a reservation. Recheck headroom when syncing
//! the SQLite snapshot, including on warm reads after a cgroup limit change.
use super::ROW_BYTES;
use std::env;

const MIB: u64 = 1 << 20;

#[derive(Clone, Copy)]
pub(super) struct Capacity {
    pub rows: usize,
    pub reason: &'static str,
}

#[derive(Default)]
struct Memory {
    total: Option<u64>,
    available: Option<u64>,
}

impl Capacity {
    pub fn detect(resident: usize) -> Self {
        let max_mib = env::var("MEMORA_INDEX_MATRIX_MIB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        Self::for_memory(memory(), resident, max_mib)
    }

    fn for_memory(mem: Memory, resident: usize, max_mib: Option<u64>) -> Self {
        // Leave space for the model, SQLite, working set and other readers.
        // The reader's own matrix already counts against available memory.
        let mut bytes = 512 * MIB;
        let mut reason = "ceiling";
        for (limit, label) in [
            (mem.total.map_or(256 * MIB, |t| t / 8), "memory"),
            (
                mem.available
                    .map_or(u64::MAX, |a| a.saturating_add(resident as u64) / 4),
                "pressure",
            ),
            (
                max_mib.unwrap_or(u64::MAX).saturating_mul(MIB),
                "configured",
            ),
        ] {
            if limit <= bytes {
                bytes = limit;
                reason = label;
            }
        }
        Self {
            rows: bytes as usize / ROW_BYTES,
            reason,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn field(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        let mut fields = l.split_whitespace();
        if fields.next()? == name {
            fields.next()?.parse().ok()
        } else {
            None
        }
    })
}

#[cfg(any(target_os = "linux", test))]
impl Memory {
    fn constrain(&mut self, limit: u64, current: Option<u64>, inactive: u64) {
        self.total = Some(self.total.unwrap_or(u64::MAX).min(limit));
        if let Some(used) = current {
            let free = limit.saturating_sub(used.saturating_sub(inactive));
            self.available = Some(self.available.unwrap_or(u64::MAX).min(free));
        }
    }
}

#[cfg(target_os = "linux")]
fn memory() -> Memory {
    use std::{fs, path::Path};
    let info = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut mem = Memory {
        total: field(&info, "MemTotal:").and_then(|n| n.checked_mul(1024)),
        available: field(&info, "MemAvailable:").and_then(|n| n.checked_mul(1024)),
    };
    let groups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    for line in groups.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(_), Some(controllers), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (base, limit, usage, inactive) = if controllers.is_empty() {
            (
                "/sys/fs/cgroup",
                "memory.max",
                "memory.current",
                "inactive_file",
            )
        } else if controllers.split(',').any(|v| v == "memory") {
            (
                "/sys/fs/cgroup/memory",
                "memory.limit_in_bytes",
                "memory.usage_in_bytes",
                "total_inactive_file",
            )
        } else {
            continue;
        };
        // Container namespaces may expose only the root. Check every
        // visible ancestor as a parent can be tighter than the leaf.
        let relative = Path::new(path.trim_start_matches('/'));
        let relative = if relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            relative
        } else {
            Path::new("")
        };
        for dir in relative.ancestors() {
            let dir = Path::new(base).join(dir);
            let number = |name: &str| {
                fs::read_to_string(dir.join(name))
                    .ok()?
                    .trim()
                    .parse::<u64>()
                    .ok()
            };
            if let Some(max) = number(limit) {
                let reclaimable = fs::read_to_string(dir.join("memory.stat"))
                    .ok()
                    .and_then(|s| field(&s, inactive))
                    .unwrap_or(0);
                mem.constrain(max, number(usage), reclaimable);
            }
        }
    }
    mem
}

#[cfg(target_os = "macos")]
fn memory() -> Memory {
    use std::sync::OnceLock;
    static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
    // SAFETY: use one process-lifetime host port. Both output buffers and
    // counts match the platform ABI. Only read the buffers on success.
    unsafe {
        let mut total = 0_u64;
        let mut len = size_of::<u64>();
        let ok = libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) == 0;
        let mut vm: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // libc marks this binding deprecated in favor of the mach2 crate.
        #[allow(deprecated)]
        let host = *HOST.get_or_init(|| libc::mach_host_self());
        let page = libc::sysconf(libc::_SC_PAGESIZE);
        let available = if page > 0
            && libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut count)
                == libc::KERN_SUCCESS
        {
            Some((u64::from(vm.free_count) + u64::from(vm.inactive_count)) * page as u64)
        } else {
            None
        };
        Memory {
            total: ok.then_some(total),
            available,
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn memory() -> Memory {
    Memory::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caps_follow_parent_limits_headroom_and_explicit_ceiling() {
        let mut m = Memory {
            total: Some(64 << 30),
            available: Some(8 << 30),
        };
        m.constrain(4 << 30, Some(3 << 30), 1 << 30);
        assert_eq!(Capacity::for_memory(m, 0, None).rows, 131072);
        let mut m = Memory::default();
        m.constrain(2 << 30, None, 0);
        m.constrain(4 << 30, None, 0);
        assert_eq!(Capacity::for_memory(m, 0, None).rows, 65536);
        let pressure = |held| {
            Capacity::for_memory(
                Memory {
                    total: Some(8 << 30),
                    available: Some(512 * MIB),
                },
                held,
                None,
            )
        };
        assert_eq!(pressure(0).rows, 32768);
        assert_eq!(pressure(512 << 20).rows, 65536);
        assert_eq!(pressure(0).reason, "pressure");
        assert_eq!(Capacity::for_memory(Memory::default(), 0, Some(0)).rows, 0);
        assert_eq!(Capacity::for_memory(Memory::default(), 0, None).rows, 65536);
        assert_eq!(
            field("file 32\ninactive_file 1234\n", "inactive_file"),
            Some(1234)
        );
    }
}
