// SPDX-License-Identifier: AGPL-3.0-or-later
use super::{
    active_path, err, fail, progress_file, read, write, Active, McpJobState, R, MIB,
    RAM_BUFFER,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn proc_kib(data: &str, key: &str) -> R<u64> {
    let kib = data
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| format!("SAFETY_GUARD_UNAVAILABLE: {key}"))?;
    kib.checked_mul(1024).ok_or_else(|| fail("SAFETY_GUARD_UNAVAILABLE: memory overflow"))
}

pub(super) fn available() -> R<u64> {
    let memory = fs::read_to_string("/proc/meminfo").map_err(err)?;
    let host = proc_kib(&memory, "MemAvailable:")?;
    let cgroup = fs::read_to_string("/proc/self/cgroup").map_err(err)?;
    let relative = cgroup.lines().find_map(|line| line.strip_prefix("0::")).unwrap_or("/");
    let directory = PathBuf::from("/sys/fs/cgroup").join(relative.trim_start_matches('/'));
    let mut available = host;
    for path in directory.ancestors().take_while(|path| path.starts_with("/sys/fs/cgroup")) {
        let limit = match fs::read_to_string(path.join("memory.max")) {
            Ok(limit) => limit,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(err(error)),
        };
        if limit.trim() != "max" {
            let limit = limit.trim().parse::<u64>().map_err(err)?;
            let used = fs::read_to_string(path.join("memory.current")).map_err(err)?;
            available = available.min(limit.saturating_sub(used.trim().parse::<u64>().map_err(err)?));
        }
    }
    Ok(available)
}

pub(super) fn memory() -> R<(usize, usize, usize)> {
    let status = fs::read_to_string("/proc/self/status").map_err(err)?;
    // RLIMIT_AS accounts for mapped virtual address space, including reserved stacks.
    Ok((
        proc_kib(&status, "VmHWM:")? as usize,
        proc_kib(&status, "VmPeak:")? as usize,
        proc_kib(&status, "VmSize:")? as usize,
    ))
}

pub(super) fn root() -> R<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .ok_or_else(|| fail("SAFETY_GUARD_UNAVAILABLE: cache path"))?;
    let path = base.join("personal-solver-kaggle");
    fs::create_dir_all(&path).map_err(err)?;
    Ok(path)
}

pub(crate) fn try_lock(path: PathBuf) -> R<Option<File>> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(err)?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(lock));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(err(error))
    }
}

fn cache_lock() -> R<Option<File>> {
    try_lock(root()?.join(".lock"))
}

fn control(input: &Value) -> R<Value> {
    if cache_lock()?.is_some() {
        return Ok(json!({"status": "IDLE"}));
    }
    let active = match read(&active_path()?) {
        Ok(active) => active,
        Err(_) => return Ok(json!({"status": "IDLE"})),
    };
    let id = super::text(&active["job_id"])?;
    let cancel = progress_file(id, "cancel")?;
    if input["action"] == "status" {
        return Ok(json!({
            "status": "RUNNING", "job_id": id, "operation": active["operation"],
            "worker_pid": active["worker_pid"], "cancel_requested": cancel.exists(),
            "progress": read(&progress_file(id, "progress")?).ok(),
        }));
    }
    if input["job_id"] != active["job_id"] {
        return Err(fail("INVALID_INPUT: matching job_id required"));
    }
    if input["action"] == "stop" {
        if active["operation"] != "solve_spot" {
            return Err(fail("INVALID_INPUT: stop requires a solve job"));
        }
        File::create(progress_file(id, "stop")?).map_err(err)?;
        return Ok(json!({"status": "STOPPING", "job_id": id}));
    }
    File::create(cancel).map_err(err)?;
    Ok(json!({"status": "CANCEL_REQUESTED", "job_id": id}))
}

fn worker_budget() -> R<u64> {
    let bytes = available()?;
    let budget = (2560 * MIB).min(bytes.saturating_mul(60) / 100);
    if budget < 64 * MIB {
        return Err(format!(
            "MEMORY_PRESSURE: available_bytes={bytes}; effective_budget_bytes={budget}; buffer_bytes={RAM_BUFFER}"
        ));
    }
    Ok(budget)
}

fn watchdog_seconds(request: &Value) -> f64 {
    let default = if request["operation"] == "solve_spot" {
        request["input"]["settings"]["time_limit_s"].as_f64().unwrap_or(300.0)
            .clamp(0.001, 3600.0) + 60.0
    } else {
        120.0
    };
    std::env::var("PERSONAL_SOLVER_WATCHDOG_CAP_S")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.001)
        .map_or(default, |seconds| seconds.min(default))
}

pub(super) fn supervise_cancel(
    request: &Value,
    cancel: Option<&AtomicBool>,
    mcp_job: Option<&McpJobState>,
) -> R<Value> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(fail("CANCELLED"));
    }
    if request["operation"] == "manage_solutions"
        && matches!(request["input"]["action"].as_str(), Some("status" | "cancel" | "stop"))
    {
        return control(&request["input"]);
    }
    let _lock = cache_lock()?.ok_or_else(|| fail("BUSY: active job"))?;
    let budget = worker_budget()?;
    let cache = root()?;
    let parent = std::process::id();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(err)?.as_nanos();
    let id = mcp_job.map_or_else(|| format!("{parent}-{now}"), |job| job.id.clone());
    let report = progress_file(&id, "worker-report")?;
    let progress = progress_file(&id, "progress")?;
    let stop = progress_file(&id, "stop")?;
    let cancel_file = progress_file(&id, "cancel")?;
    let active = active_path()?;
    let temporary = active.with_extension("tmp");
    let _artifacts = [
        Active(report.clone()), Active(progress.clone()),
        Active(progress.with_extension("progress-tmp")), Active(stop.clone()),
        Active(cancel_file.clone()), Active(active.clone()), Active(temporary.clone()),
    ];
    let mut command = Command::new(std::env::current_exe().map_err(err)?);
    command.arg("--worker").arg(budget.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::from(File::create(&report).map_err(err)?))
        .stderr(Stdio::inherit());
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent as libc::pid_t {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            if libc::getrlimit(libc::RLIMIT_AS, &mut limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            limit.rlim_max = limit.rlim_max.min(budget as libc::rlim_t);
            limit.rlim_cur = limit.rlim_cur.min(limit.rlim_max);
            if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = command.spawn().map_err(err)?;
    let pid = child.id();
    let result = (|| {
        write(&temporary, &json!({
            "job_id": id, "operation": request["operation"], "worker_pid": pid,
        }))?;
        fs::rename(&temporary, &active).map_err(err)?;
        let mut worker_request = request.clone();
        worker_request["worker_job_id"] = json!(id);
        let stdin = child.stdin.take().ok_or("worker stdin")?;
        serde_json::to_writer(stdin, &worker_request).map_err(err)?;
        let start = Instant::now();
        let watchdog = Duration::from_secs_f64(watchdog_seconds(request));
        loop {
            if let Some(job) = mcp_job {
                job.started.store(true, Ordering::Release);
                if job.stop.load(Ordering::Acquire) && !stop.exists() {
                    File::create(&stop).map_err(err)?;
                }
                if let Ok(value) = read(&progress) {
                    *job.progress.lock().map_err(err)? = Some(value);
                }
            }
            if let Some(status) = child.try_wait().map_err(err)? {
                if !status.success() {
                    return Err(format!("WORKER_CRASH: {status}"));
                }
                return read(&report);
            }
            if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) || cancel_file.exists() {
                return Err(fail("CANCELLED"));
            }
            if start.elapsed() > watchdog {
                return Err(fail("TIME_LIMIT_REACHED: hard watchdog"));
            }
            if available()? < 64 * MIB {
                return Err(fail("MEMORY_PRESSURE"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = fs::remove_dir_all(cache.join(format!(".pending-{pid}")));
    result
}
