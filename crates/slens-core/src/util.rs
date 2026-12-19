//! Filesystem helpers: parallel du with hardlink dedup, statvfs, atomic writes.

use crate::model::Disk;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::HashSet;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Bytes allocated on disk for a file (`st_blocks * 512`).
pub fn alloc_bytes(md: &std::fs::Metadata) -> u64 {
    md.blocks() * 512
}

/// Configure the global rayon pool once (bounded, so scans stay light).
pub fn init_pool() {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(|i| format!("slens-scan-{i}")).build_global();
}

/// Set of `(dev, inode)` already counted; only files with `nlink > 1` are inserted.
#[derive(Default)]
pub struct InodeSet(Mutex<HashSet<(u64, u64)>>);

impl InodeSet {
    /// Returns true if this inode was not seen before (and records it).
    pub fn first_time(&self, md: &std::fs::Metadata) -> bool {
        if md.nlink() <= 1 {
            return true;
        }
        match self.0.lock() {
            Ok(mut g) => g.insert((md.dev(), md.ino())),
            Err(_) => true,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DuStats {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
    /// Newest mtime (unix seconds) of any entry inside, 0 if none.
    pub newest_mtime: i64,
}

#[derive(Default)]
struct DuAcc {
    bytes: AtomicU64,
    files: AtomicU64,
    dirs: AtomicU64,
    errors: AtomicU64,
    newest: AtomicI64,
}

/// `du -sx` equivalent: allocated bytes, directories included, hardlinks
/// counted once (per `seen`), symlinks not followed, mount points not crossed.
pub fn du(path: &Path, seen: &InodeSet) -> DuStats {
    let acc = DuAcc::default();
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if seen.first_time(&md) {
                acc.bytes.fetch_add(alloc_bytes(&md), Ordering::Relaxed);
            }
            if md.is_dir() {
                acc.dirs.fetch_add(1, Ordering::Relaxed);
                acc.newest.fetch_max(md.mtime(), Ordering::Relaxed);
                walk(path, md.dev(), seen, &acc);
            } else {
                acc.files.fetch_add(1, Ordering::Relaxed);
                acc.newest.fetch_max(md.mtime(), Ordering::Relaxed);
            }
        }
        Err(_) => return DuStats::default(),
    }
    DuStats {
        bytes: acc.bytes.into_inner(),
        files: acc.files.into_inner(),
        dirs: acc.dirs.into_inner(),
        errors: acc.errors.into_inner(),
        newest_mtime: acc.newest.into_inner(),
    }
}

fn walk(dir: &Path, dev: u64, seen: &InodeSet, acc: &DuAcc) {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => {
            acc.errors.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut newest = 0i64;
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else {
            acc.errors.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        if md.dev() != dev {
            continue; // other filesystem
        }
        newest = newest.max(md.mtime());
        if md.is_dir() {
            bytes += alloc_bytes(&md);
            subdirs.push(e.path());
        } else {
            if seen.first_time(&md) {
                bytes += alloc_bytes(&md);
            }
            files += 1;
        }
    }
    acc.bytes.fetch_add(bytes, Ordering::Relaxed);
    acc.files.fetch_add(files, Ordering::Relaxed);
    acc.dirs.fetch_add(subdirs.len() as u64, Ordering::Relaxed);
    acc.newest.fetch_max(newest, Ordering::Relaxed);
    if subdirs.len() > 1 {
        subdirs.par_iter().for_each(|d| walk(d, dev, seen, acc));
    } else {
        for d in &subdirs {
            walk(d, dev, seen, acc);
        }
    }
}

/// Disk usage of the filesystem containing `path`.
pub fn disk_usage(path: &Path) -> Disk {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return Disk::default();
    };
    // SAFETY: statvfs writes into the zeroed struct; we check the return code.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Disk::default();
    }
    let f = s.f_frsize;
    let total = s.f_blocks * f;
    let free = s.f_bfree * f;
    let avail = s.f_bavail * f;
    let used = total.saturating_sub(free);
    let denom = used + avail;
    Disk {
        mount: path.to_string_lossy().into_owned(),
        total_bytes: total,
        used_bytes: used,
        free_bytes: free,
        avail_bytes: avail,
        used_percent: if denom > 0 { (used as f64 * 1000.0 / denom as f64).round() / 10.0 } else { 0.0 },
    }
}

/// atime mode of the mount containing `path` according to `/proc/mounts`.
pub fn atime_mode(mounts: &str, path: &str) -> String {
    let mut best: Option<(usize, String)> = None;
    for line in mounts.lines() {
        let mut it = line.split_whitespace();
        let (_, Some(mp), _, Some(opts)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
        let mp = mp.replace("\\040", " ");
        let matches = path == mp || mp == "/" || path.starts_with(&format!("{mp}/"));
        if matches && best.as_ref().is_none_or(|(l, _)| mp.len() >= *l) {
            let mode = if opts.split(',').any(|o| o == "noatime") {
                "noatime"
            } else if opts.split(',').any(|o| o == "strictatime") {
                "strictatime"
            } else {
                "relatime"
            };
            best = Some((mp.len(), mode.to_string()));
        }
    }
    best.map(|(_, m)| m).unwrap_or_else(|| "relatime".into())
}

/// Write a file atomically (tmp + fsync + rename) with the given mode.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().context("no parent dir")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("f"), std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Human-readable size (binary units), e.g. `1.4 GiB`.
pub fn human_bytes(b: u64) -> String {
    const U: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", U[i])
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Parse sizes like `20G`, `500MB`, `1.5GiB`, `123` (bytes).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let idx = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(idx);
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0f64.powi(4),
        _ => return None,
    };
    Some((n * mult) as u64)
}

/// Random hex string from /dev/urandom (fallback: time + pid).
pub fn random_hex(nbytes: usize) -> String {
    use std::io::Read;
    let mut buf = vec![0u8; nbytes];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).is_err() {
        let seed = now_ms() ^ (std::process::id() as u128) << 64;
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (seed >> ((i % 16) * 8)) as u8;
        }
    }
    hex::encode(buf)
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}

/// Days between two unix timestamps (floor).
pub fn days_between(earlier: i64, later: i64) -> i64 {
    (later - earlier).max(0) / 86_400
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn du_counts_hardlinks_once() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        std::fs::write(&a, vec![1u8; 100_000]).unwrap();
        std::fs::hard_link(&a, d.path().join("b")).unwrap();
        std::os::unix::fs::symlink(&a, d.path().join("c")).unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/x"), vec![2u8; 5000]).unwrap();
        let s = du(d.path(), &InodeSet::default());
        let file_a = std::fs::metadata(&a).unwrap().blocks() * 512;
        let file_x = std::fs::metadata(d.path().join("sub/x")).unwrap().blocks() * 512;
        let dir_blocks =
            std::fs::metadata(d.path()).unwrap().blocks() * 512 + std::fs::metadata(d.path().join("sub")).unwrap().blocks() * 512;
        let link = std::fs::symlink_metadata(d.path().join("c")).unwrap().blocks() * 512;
        assert_eq!(s.bytes, file_a + file_x + dir_blocks + link);
        assert_eq!(s.files, 4);
    }

    #[test]
    fn atime_modes() {
        let m = "/dev/a / ext4 rw,noatime 0 0\n/dev/b /home ext4 rw,relatime 0 0\n";
        assert_eq!(atime_mode(m, "/usr/bin/x"), "noatime");
        assert_eq!(atime_mode(m, "/home/u"), "relatime");
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("20G"), Some(20 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("1.5 MiB"), Some(1_572_864));
        assert_eq!(parse_size("12"), Some(12));
        assert_eq!(parse_size("x"), None);
        assert_eq!(human_bytes(1536), "1.5 KiB");
    }
}
