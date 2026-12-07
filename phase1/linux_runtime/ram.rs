// SPDX-License-Identifier: AGPL-3.0-or-later
use super::proc_kib;
use crate::{MIB, R};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

fn unavailable(reason: &str) -> String {
    format!("SAFETY_GUARD_UNAVAILABLE: {reason}")
}

pub(crate) fn available() -> R<u64> {
    let read = |path| fs::read_to_string(path).map_err(|e| unavailable(&format!("{path}: {e}")));
    let host = proc_kib(&read("/proc/meminfo")?, "MemAvailable:")?;
    headroom(
        host,
        &read("/proc/self/cgroup")?,
        &read("/proc/self/mountinfo")?,
        |path| fs::read_to_string(path),
    )
}

// mountinfo paths encode spaces, tabs, linefeeds and backslashes as octal escapes.
fn mount_path(value: &str) -> PathBuf {
    PathBuf::from(
        value
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\"),
    )
}

fn headroom(
    host: u64,
    groups: &str,
    mounts: &str,
    read: impl Fn(&Path) -> io::Result<String>,
) -> R<u64> {
    let mut available = host;
    let mut unified = None;
    let mut legacy = None;
    for line in groups.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(id), Some(controllers), Some(relative)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if id == "0" && controllers.is_empty() {
            unified = Some(relative);
        } else if controllers.split(',').any(|value| value == "memory") {
            legacy = Some(relative);
        }
    }
    for (group, v2) in [(unified, true), (legacy, false)] {
        let Some(group) = group else { continue };
        let group = Path::new(group);
        if !group.is_absolute()
            || group
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(unavailable("invalid /proc/self/cgroup path"));
        }
        let mut found = false;
        for line in mounts.lines() {
            let Some((left, right)) = line.split_once(" - ") else {
                continue;
            };
            let fields: Vec<_> = right.split_whitespace().collect();
            let controller = if v2 {
                fields.first() == Some(&"cgroup2")
            } else {
                fields.first() == Some(&"cgroup")
                    && fields
                        .get(2)
                        .is_some_and(|opts| opts.split(',').any(|value| value == "memory"))
            };
            if !controller {
                continue;
            }
            let mut paths = left.split_whitespace().skip(3);
            let (Some(root), Some(mount)) = (paths.next(), paths.next()) else {
                continue;
            };
            let root = mount_path(root);
            let mount = mount_path(mount);
            let relative = match group.strip_prefix(&root) {
                Ok(path) => path,
                // Inside a cgroup namespace, /proc paths are namespace-relative even
                // when an existing mount exposes a differently named subtree.
                Err(_) if group == Path::new("/") => Path::new(""),
                Err(_) => continue,
            };
            let directory = if relative.as_os_str().is_empty() {
                mount.clone()
            } else {
                mount.join(relative)
            };
            if v2 {
                match read(&directory.join("cgroup.controllers")) {
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(unavailable(&format!("cgroup.controllers: {error}"))),
                }
            }
            let (limit_name, usage_name) = if v2 {
                ("memory.max", "memory.current")
            } else {
                ("memory.limit_in_bytes", "memory.usage_in_bytes")
            };
            for path in directory
                .ancestors()
                .take_while(|path| path.starts_with(&mount))
            {
                let limit = match read(&path.join(limit_name)) {
                    Ok(limit) => limit,
                    // A v2 cgroup without the memory controller enabled here can
                    // still be constrained by an ancestor.
                    Err(error) if v2 && error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(unavailable(&format!("{limit_name}: {error}"))),
                };
                if v2 && limit.trim() == "max" {
                    continue;
                }
                let parse = |value: &str| {
                    value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| unavailable("invalid cgroup memory counter"))
                };
                let limit = parse(&limit)?;
                // v1 exposes PAGE_COUNTER_MAX (page-rounded LONG_MAX) for unlimited.
                if !v2 && limit >= (1_u64 << 62) {
                    continue;
                }
                let used = read(&path.join(usage_name))
                    .map_err(|e| unavailable(&format!("{usage_name}: {e}")))?;
                available = available.min(limit.saturating_sub(parse(&used)?));
            }
            found = true;
        }
        // Do not silently trust the host if a reported controller is hidden.
        if !found {
            return Err(unavailable("cgroup memory mount not visible"));
        }
    }
    Ok(available)
}

pub(super) fn effective_budget(available: u64, configured: Option<&str>) -> R<u64> {
    match configured {
        None => Ok((2560 * MIB).min(available.saturating_mul(60) / 100)),
        Some(value) => {
            let cap = value
                .parse::<u64>()
                .ok()
                .filter(|n| *n >= 64)
                .and_then(|n| n.checked_mul(MIB))
                .ok_or_else(|| {
                    unavailable("PERSONAL_SOLVER_RAM_BUDGET_MIB must be an integer >= 64")
                })?;
            // Preserve space for the notebook, MCP, and tunnel in the same cgroup.
            let reserve = (1024 * MIB).max(available / 10);
            Ok(cap.min(available.saturating_sub(reserve)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V2: &str = "30 1 0:5 / /sys/fs/cgroup rw - cgroup2 cgroup rw";
    const V1: &str = "30 1 0:5 /batch /sys/fs/cgroup/mem rw - cgroup cgroup rw,memory";

    fn verify(groups: &str, mount: &str, files: &[(&str, &str)]) -> R<u64> {
        headroom(3000, groups, mount, |path| {
            files
                .iter()
                .find(|(name, _)| Path::new(name) == path)
                .map(|(_, value)| value.to_string())
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        })
    }

    #[test]
    fn v2_uses_tightest_ancestor_and_clamps_over_limit() {
        let files = [
            ("/sys/fs/cgroup/worker/solver/cgroup.controllers", "memory"),
            ("/sys/fs/cgroup/worker/solver/memory.max", "max"),
            ("/sys/fs/cgroup/worker/memory.max", "2000"),
            ("/sys/fs/cgroup/worker/memory.current", "1400"),
        ];
        assert_eq!(verify("0::/worker/solver", V2, &files).unwrap(), 600);
        let mut over = files;
        over[3].1 = "2200";
        assert_eq!(verify("0::/worker/solver", V2, &over).unwrap(), 0);
    }

    #[test]
    fn v1_mount_base_and_v2_namespace_root() {
        let files = [
            (
                "/sys/fs/cgroup/mem/solver/memory.limit_in_bytes",
                "9223372036854771712",
            ),
            ("/sys/fs/cgroup/mem/memory.limit_in_bytes", "2000"),
            ("/sys/fs/cgroup/mem/memory.usage_in_bytes", "1900"),
        ];
        assert_eq!(verify("4:memory:/batch/solver", V1, &files).unwrap(), 100);
        let v2 = "30 1 0:5 /workload /sys/fs/cgroup rw - cgroup2 cgroup rw";
        assert_eq!(
            verify(
                "0::/",
                v2,
                &[
                    ("/sys/fs/cgroup/cgroup.controllers", "memory"),
                    ("/sys/fs/cgroup/memory.max", "4000"),
                    ("/sys/fs/cgroup/memory.current", "300"),
                ]
            )
            .unwrap(),
            3000
        );
    }

    #[test]
    fn bad_or_hidden_limits_fail_closed() {
        assert!(verify("0::/", "", &[]).is_err());
        assert!(verify(
            "0::/",
            V2,
            &[
                ("/sys/fs/cgroup/cgroup.controllers", "memory"),
                ("/sys/fs/cgroup/memory.max", "1000"),
            ]
        )
        .is_err());
        assert!(verify(
            "0::/hidden",
            V2,
            &[("/sys/fs/cgroup/cgroup.controllers", "memory"),]
        )
        .is_err());
    }

    #[test]
    fn explicit_ceiling_cannot_override_headroom() {
        assert_eq!(
            effective_budget(30_720 * MIB, Some("24576")).unwrap(),
            24576 * MIB
        );
        assert_eq!(
            effective_budget(4096 * MIB, Some("24576")).unwrap(),
            3072 * MIB
        );
        assert_eq!(
            effective_budget(4096 * MIB, None).unwrap(),
            4096 * MIB * 60 / 100
        );
        assert!(effective_budget(30_720 * MIB, Some("bad")).is_err());
        assert!(effective_budget(30_720 * MIB, Some("18446744073709551615")).is_err());
    }
}
