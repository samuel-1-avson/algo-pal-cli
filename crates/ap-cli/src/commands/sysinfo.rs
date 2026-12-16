//! OS probes for `algopal doctor`: filesystem space, physical memory and
//! process resident memory.
//!
//! Backed by the `sysinfo` crate so the workspace's `forbid(unsafe_code)`
//! stands on every platform. Each probe returns `None` when the operating
//! system refuses the answer or reports zero (an unsupported host), so the
//! doctor reports `null` rather than guessing.

use std::path::{Component, Path};

use sysinfo::{Disks, Pid, ProcessesToUpdate, System};

/// Free bytes available to this user and total bytes of the filesystem holding
/// `path`, or `None` when the OS cannot say.
///
/// The filesystem is the disk whose mount point is the longest prefix of
/// `path`; when `path` does not exist yet its existing ancestors are tried.
#[must_use]
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let disks = Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64, u64)> = None;
    for probe in ancestors(path) {
        for disk in disks.list() {
            let mount = disk.mount_point();
            if !probe.starts_with(mount) {
                continue;
            }
            let total = disk.total_space();
            if total == 0 {
                continue;
            }
            let depth = mount.components().count();
            if best.is_none_or(|(known, _, _)| depth > known) {
                best = Some((depth, disk.available_space(), total));
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|(_, free, total)| (free, total))
}

/// Total and available physical memory in bytes, or `None` when unknown.
#[must_use]
pub fn memory() -> Option<(u64, u64)> {
    let mut system = System::new();
    system.refresh_memory();
    let total = system.total_memory();
    let available = system.available_memory();
    (total > 0).then_some((total, available))
}

/// Resident set size of this process in bytes, or `None` when unknown.
#[must_use]
pub fn own_rss_bytes() -> Option<u64> {
    rss_bytes(std::process::id())
}

/// Resident set size of another process in bytes, or `None` when unknown or
/// when the process is gone.
#[must_use]
pub fn rss_bytes(pid: u32) -> Option<u64> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    let rss = system.process(pid).map(sysinfo::Process::memory)?;
    (rss > 0).then_some(rss)
}

/// `path` and its ancestors, most specific first, normalizing `.` segments.
fn ancestors(path: &Path) -> Vec<&Path> {
    let mut probes = Vec::new();
    let mut current = path;
    // Strip a trailing `.` component so the probe names the directory itself.
    while let Some(last) = current.components().next_back() {
        if matches!(last, Component::CurDir) {
            if let Some(parent) = current.parent() {
                current = parent;
            }
            continue;
        }
        break;
    }
    loop {
        probes.push(current);
        match current.parent() {
            Some(parent) if parent != current => current = parent,
            _ => break,
        }
    }
    probes
}
