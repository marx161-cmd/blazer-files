//! Mount table parsing, used for the per-path read-only capability and for
//! device facts.
//!
//! `/proc/self/mountinfo` is parsed directly (no `getmntent` C binding) and as
//! **bytes**, so a line with a non-UTF-8 mount point does not discard the whole
//! table.  Lookup is by resolved mount point (the longest prefix), with the
//! device number as the fallback for paths that reach the mount through a
//! symlink alias (`/sdcard` → `/storage/emulated/0`).

use std::io::Read;
use std::time::{Duration, Instant};

use fs_types::BPath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub mount_point: Vec<u8>,
    /// `major:minor` in the same encoding as `FileKey::a` (major << 32 | minor).
    pub dev: u64,
    pub fstype: String,
    pub source: String,
    pub options: String,
    pub super_options: String,
}

impl MountEntry {
    pub fn is_read_only(&self) -> bool {
        let ro = |s: &str| s.split(',').any(|o| o == "ro");
        ro(&self.options) || ro(&self.super_options)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MountTable {
    entries: Vec<MountEntry>,
}

impl MountTable {
    pub fn from_mountinfo(text: &str) -> Self {
        MountTable::from_mountinfo_bytes(text.as_bytes())
    }

    pub fn from_mountinfo_bytes(text: &[u8]) -> Self {
        let mut entries = Vec::new();
        for line in text.split(|b| *b == b'\n') {
            if let Some(e) = parse_mountinfo_line(line) {
                entries.push(e);
            }
        }
        MountTable { entries }
    }

    /// Read `/proc/self/mountinfo`, falling back to `/proc/mounts`.
    pub fn load() -> Self {
        if let Ok(mut f) = std::fs::File::open("/proc/self/mountinfo") {
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() {
                let t = MountTable::from_mountinfo_bytes(&buf);
                if !t.entries.is_empty() {
                    return t;
                }
            }
        }
        if let Ok(mut f) = std::fs::File::open("/proc/mounts") {
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() {
                return MountTable::from_proc_mounts_bytes(&buf);
            }
        }
        MountTable::default()
    }

    pub fn from_proc_mounts(text: &str) -> Self {
        MountTable::from_proc_mounts_bytes(text.as_bytes())
    }

    pub fn from_proc_mounts_bytes(text: &[u8]) -> Self {
        let mut entries = Vec::new();
        for line in text.split(|b| *b == b'\n') {
            let fields: Vec<&[u8]> = line
                .split(|b| *b == b' ' || *b == b'\t')
                .filter(|f| !f.is_empty())
                .collect();
            if fields.len() < 4 {
                continue;
            }
            entries.push(MountEntry {
                mount_point: unescape_octal(fields[1]),
                dev: 0,
                fstype: String::from_utf8_lossy(fields[2]).into_owned(),
                source: String::from_utf8_lossy(&unescape_octal(fields[0])).into_owned(),
                options: String::from_utf8_lossy(fields[3]).into_owned(),
                super_options: String::new(),
            });
        }
        MountTable { entries }
    }

    pub fn entries(&self) -> &[MountEntry] {
        &self.entries
    }

    /// Longest mount point that is a prefix of `path` (segment-wise).  `path`
    /// must already be resolved (no symlink aliases).
    pub fn mount_for(&self, path: &BPath) -> Option<&MountEntry> {
        self.mount_for_bytes(&path.to_bytes())
    }

    pub fn mount_for_bytes(&self, path: &[u8]) -> Option<&MountEntry> {
        self.entries
            .iter()
            .filter(|e| is_prefix(&e.mount_point, path))
            .max_by_key(|e| e.mount_point.len())
    }

    pub fn is_read_only(&self, path: &BPath) -> bool {
        self.mount_for(path).map(|e| e.is_read_only()).unwrap_or(false)
    }

    /// Read-only for an already-resolved path.
    pub fn is_read_only_resolved(&self, path: &[u8]) -> bool {
        self.mount_for_bytes(path)
            .map(|e| e.is_read_only())
            .unwrap_or(false)
    }

    /// Read-only by device number, for paths reached through a mount alias.
    pub fn is_read_only_dev(&self, dev: u64) -> bool {
        self.entries
            .iter()
            .filter(|e| e.dev == dev)
            .next_back()
            .map(|e| e.is_read_only())
            .unwrap_or(false)
    }

    pub fn fstype_at(&self, path: &BPath) -> Option<&str> {
        self.mount_for(path).map(|e| e.fstype.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Cheap equality fingerprint, used to refresh the cached table.
    pub fn fingerprint(&self) -> usize {
        let mut h: usize = self.entries.len();
        for e in &self.entries {
            h = h
                .wrapping_mul(31)
                .wrapping_add(e.mount_point.len())
                .wrapping_add(e.options.len())
                .wrapping_add(e.fstype.len());
        }
        h
    }
}

/// Lookup cache with a short TTL, so a newly mounted SD card or USB volume is
/// seen without an explicit refresh while `caps()` stays cheap.
#[derive(Debug, Default)]
pub struct MountCache {
    table: MountTable,
    loaded_at: Option<Instant>,
}

impl MountCache {
    const TTL: Duration = Duration::from_secs(1);

    pub fn refresh_if_stale(&mut self) {
        let stale = self
            .loaded_at
            .map(|t| t.elapsed() >= Self::TTL)
            .unwrap_or(true);
        if stale {
            self.refresh();
        }
    }

    pub fn get(&mut self) -> &MountTable {
        self.refresh_if_stale();
        &self.table
    }

    pub fn refresh(&mut self) {
        self.table = MountTable::load();
        self.loaded_at = Some(Instant::now());
    }
}

/// Prefix check on full path bytes with a segment boundary.
fn is_prefix(mount: &[u8], path: &[u8]) -> bool {
    if mount == b"/" {
        return true;
    }
    if !path.starts_with(mount) {
        return false;
    }
    path.len() == mount.len() || path[mount.len()] == b'/'
}

/// Decode `\040`-style escapes used by mountinfo.
pub fn unescape_octal(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'\\' && i + 3 < input.len() {
            let d = &input[i + 1..i + 4];
            if d.iter().all(|b| (b'0'..=b'7').contains(b)) {
                let v = (d[0] - b'0') * 64 + (d[1] - b'0') * 8 + (d[2] - b'0');
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

/// Parse one mountinfo line:
/// `36 35 98:0 /mnt1 /mnt2 rw,noatime master:1 - ext3 /dev/root rw,errors=continue`
pub fn parse_mountinfo_line(line: &[u8]) -> Option<MountEntry> {
    let sep = find(line, b" - ")?;
    let left = &line[..sep];
    let right = &line[sep + 3..];
    let lf: Vec<&[u8]> = left
        .split(|b| *b == b' ')
        .filter(|f| !f.is_empty())
        .collect();
    let rf: Vec<&[u8]> = right
        .split(|b| *b == b' ')
        .filter(|f| !f.is_empty())
        .collect();
    if lf.len() < 6 || rf.len() < 3 {
        return None;
    }
    let dev = parse_dev(lf[2])?;
    Some(MountEntry {
        mount_point: unescape_octal(lf[4]),
        dev,
        fstype: String::from_utf8_lossy(rf[0]).into_owned(),
        source: String::from_utf8_lossy(rf[1]).into_owned(),
        options: String::from_utf8_lossy(lf[5]).into_owned(),
        super_options: String::from_utf8_lossy(rf[2]).into_owned(),
    })
}

fn parse_dev(field: &[u8]) -> Option<u64> {
    let colon = field.iter().position(|b| *b == b':')?;
    let major: u64 = std::str::from_utf8(&field[..colon]).ok()?.parse().ok()?;
    let minor: u64 = std::str::from_utf8(&field[colon + 1..]).ok()?.parse().ok()?;
    Some((major << 32) | minor)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
22 1 0:21 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p4 rw,space_cache=v2
23 22 0:22 / /proc rw,nosuid,nodev,noexec,relatime shared:2 - proc proc rw
24 22 0:23 / /sys ro,nosuid,nodev,noexec,relatime shared:3 - sysfs sysfs ro
26 22 0:25 / /dev/shm rw,nosuid,nodev shared:4 - tmpfs tmpfs rw,inode64
40 22 0:40 / /tmp rw,relatime shared:5 - tmpfs tmpfs rw
41 22 0:41 / /mnt/with\\040space ro - ext4 /dev/sdb1 ro
";

    #[test]
    fn parses_mountinfo() {
        let t = MountTable::from_mountinfo(SAMPLE);
        assert_eq!(t.entries().len(), 6);
        assert_eq!(t.entries()[0].fstype, "btrfs");
        assert_eq!(t.entries()[0].dev, 21);
        assert_eq!(t.entries()[4].mount_point, b"/tmp");
        assert_eq!(t.entries()[5].mount_point, b"/mnt/with space");
        assert!(t.entries()[5].is_read_only());
    }

    #[test]
    fn longest_prefix_wins() {
        let t = MountTable::from_mountinfo(SAMPLE);
        let p = BPath::parse(b"/tmp/x").unwrap();
        assert_eq!(t.fstype_at(&p), Some("tmpfs"));
        assert!(!t.is_read_only(&p));
        let p = BPath::parse(b"/mnt/with space/f").unwrap();
        assert!(t.is_read_only(&p));
        let p = BPath::parse(b"/home/comrade").unwrap();
        assert_eq!(t.fstype_at(&p), Some("btrfs"));
        let p = BPath::parse(b"/tmpfoo").unwrap();
        assert_eq!(t.fstype_at(&p), Some("btrfs"));
    }

    #[test]
    fn device_lookup_ignores_a_lexically_wrong_alias() {
        // Android shape: `/` is ro, the emulated volume is rw on another dev.
        let t = MountTable::from_mountinfo(
            "1 0 253:0 / / ro,relatime - ext4 /dev/root ro\n\
             40 1 0:30 / /storage/emulated rw,nosuid,nodev - fuse /dev/fuse rw\n",
        );
        assert!(t.is_read_only(&BPath::parse(b"/").unwrap()));
        assert!(!t.is_read_only(&BPath::parse(b"/storage/emulated/0").unwrap()));
        // The alias `/sdcard` is not lexically under the fuse mount, but its
        // device is: the backend resolves first and asks by device.
        assert!(t.is_read_only(&BPath::parse(b"/sdcard/Download").unwrap()));
        assert!(!t.is_read_only_dev(30));
        assert!(t.is_read_only_dev(253u64 << 32));
        assert!(!t.is_read_only_resolved(b"/storage/emulated/0/x"));
        assert!(t.is_read_only_resolved(b"/srv/x"));
    }

    #[test]
    fn non_utf8_mountinfo_does_not_drop_the_table() {
        let mut line = b"1 0 8:1 / /mnt/".to_vec();
        line.push(0xff);
        line.extend_from_slice(b" rw - ext4 /dev/sda1 rw\n");
        let t = MountTable::from_mountinfo_bytes(&line);
        assert_eq!(t.entries().len(), 1);
        assert_eq!(t.entries()[0].mount_point, b"/mnt/\xff");
    }

    #[test]
    fn proc_mounts_fallback() {
        let t = MountTable::from_proc_mounts("tmpfs /tmp tmpfs rw,nosuid 0 0\n");
        assert_eq!(t.entries().len(), 1);
        assert_eq!(t.mount_for(&BPath::parse(b"/tmp/a").unwrap()).unwrap().fstype, "tmpfs");
    }

    #[test]
    fn octal_unescape() {
        assert_eq!(unescape_octal(b"a\\040b\\011c"), b"a b\tc");
        assert_eq!(unescape_octal(b"plain"), b"plain");
    }

    #[test]
    fn live_table_loads() {
        let t = MountTable::load();
        assert!(!t.is_empty(), "the host must expose /proc mounts");
    }
}
