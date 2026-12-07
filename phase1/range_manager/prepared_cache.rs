// SPDX-License-Identifier: AGPL-3.0-or-later
use super::{error, hash, Prepared, RangeResult, METHOD, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

const ENTRY_LIMIT: usize = 256;
const ENTRY_BYTES: u64 = 128 * 1024;
const CACHE_DIRECTORY: &str = "prepared-ranges-v1";

#[cfg(windows)]
fn directory() -> RangeResult<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty())
        .ok_or_else(|| error("PREPARED_RANGE_CACHE_UNAVAILABLE", "LOCALAPPDATA is missing"))?;
    Ok(PathBuf::from(local).join("PersonalSolver").join(CACHE_DIRECTORY))
}

#[cfg(target_os = "linux")]
fn directory() -> RangeResult<PathBuf> {
    crate::linux_runtime::root()
        .map(|root| root.join(CACHE_DIRECTORY))
        .map_err(|detail| error("PREPARED_RANGE_CACHE_UNAVAILABLE", &detail))
}

fn identifier(metadata: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"personal-solver/phase4b/prepared-range/v1\0");
    digest.update(metadata);
    format!("{:x}", digest.finalize())
}

#[cfg(windows)]
struct CacheLock(crate::Handle);

#[cfg(windows)]
impl CacheLock {
    fn acquire() -> RangeResult<Self> {
        let name = crate::wide("Local\\PersonalSolver-prepared-ranges-v1");
        let handle = crate::Handle(unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) });
        if handle.0.is_null() || !matches!(unsafe { WaitForSingleObject(handle.0, 3000) }, 0 | 128) {
            return Err(error("PREPARED_RANGE_CACHE_UNAVAILABLE", "Could not lock the local prepared range cache"));
        }
        Ok(Self(handle))
    }
}

#[cfg(windows)]
impl Drop for CacheLock {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.0.0) };
    }
}

#[cfg(target_os = "linux")]
struct CacheLock {
    _file: fs::File,
}

#[cfg(target_os = "linux")]
impl CacheLock {
    fn acquire() -> RangeResult<Self> {
        use std::time::{Duration, Instant};
        let directory = directory()?;
        let unavailable = |detail: &str| error("PREPARED_RANGE_CACHE_UNAVAILABLE", detail);
        fs::create_dir_all(&directory).map_err(|_| unavailable("Cannot create prepared range cache"))?;
        let path = directory.join(".lock");
        let start = Instant::now();
        loop {
            if let Some(file) = crate::linux_runtime::try_lock(path.clone())
                .map_err(|detail| unavailable(&detail))? {
                return Ok(Self { _file: file });
            }
            if start.elapsed() >= Duration::from_secs(3) {
                return Err(unavailable("Could not lock the local prepared range cache"));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn cache_entry(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

fn evict_for_entry(directory: &Path, keep: &Path) -> std::io::Result<()> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path == keep || path.extension().and_then(|s| s.to_str()) != Some("json") || !entry.file_type()?.is_file() {
            continue;
        }
        if path.file_stem().and_then(|s| s.to_str()).is_some_and(|name| crate::valid_id(name).is_ok()) {
            entries.push((entry.metadata()?.modified().unwrap_or(SystemTime::UNIX_EPOCH), path));
        }
    }
    entries.sort_unstable();
    let expired = entries.len().saturating_sub(ENTRY_LIMIT - 1);
    for (_, path) in entries.into_iter().take(expired) {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    prepared_range_id: String,
    metadata_checksum: String,
    metadata: Value,
}

pub(super) fn store(prepared: &Prepared) -> RangeResult<String> {
    let unavailable = || error("PREPARED_RANGE_CACHE_UNAVAILABLE", "Cannot write to the local prepared range cache");
    let metadata = json!(prepared);
    let bytes = serde_json::to_vec(&metadata).map_err(|_| unavailable())?;
    let id = identifier(&bytes);
    let envelope = Entry { prepared_range_id: id.clone(), metadata_checksum: hash(&bytes), metadata };
    let serialized = serde_json::to_vec(&envelope).map_err(|_| unavailable())?;
    if serialized.len() as u64 > ENTRY_BYTES {
        return Err(error("PREPARED_RANGE_CACHE_UNAVAILABLE", "Prepared metadata exceeds the cache entry limit"));
    }
    let directory = directory()?;
    let _lock = CacheLock::acquire()?;
    fs::create_dir_all(&directory).map_err(|_| unavailable())?;
    let destination = cache_entry(&directory, &id);
    let temporary = directory.join(".prepared-pending");
    let publish = || -> std::io::Result<()> {
        evict_for_entry(&directory, &destination)?;
        let mut file = fs::File::create(&temporary)?;
        file.write_all(&serialized)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &destination)
    };
    if publish().is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(unavailable());
    }
    Ok(id)
}

pub(super) fn load(id: &str) -> RangeResult<Prepared> {
    let corrupt = || error("PREPARED_RANGE_CORRUPT", "Prepared metadata failed integrity or schema validation. Prepare the spot again.");
    let path = cache_entry(&directory()?, id);
    let file = fs::File::open(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            error("PREPARED_RANGE_NOT_FOUND", "The prepared range is not present in this local cache. Prepare the spot again.")
        } else {
            error("PREPARED_RANGE_CACHE_UNAVAILABLE", "Cannot open the local prepared range cache")
        }
    })?;
    let mut bytes = Vec::new();
    file.take(ENTRY_BYTES + 1).read_to_end(&mut bytes).map_err(|_| corrupt())?;
    if bytes.len() as u64 > ENTRY_BYTES {
        return Err(corrupt());
    }
    let super::source::UniqueJson(envelope) = serde_json::from_slice(&bytes).map_err(|_| corrupt())?;
    let entry: Entry = serde_json::from_value(envelope).map_err(|_| corrupt())?;
    let bytes = serde_json::to_vec(&entry.metadata).map_err(|_| corrupt())?;
    if entry.prepared_range_id != id || entry.metadata_checksum != hash(&bytes) || identifier(&bytes) != id {
        return Err(corrupt());
    }
    let prepared: Prepared = serde_json::from_value(entry.metadata).map_err(|_| corrupt())?;
    if prepared.schema_version != SCHEMA_VERSION || prepared.calculation_method != METHOD {
        return Err(corrupt());
    }
    Ok(prepared)
}
