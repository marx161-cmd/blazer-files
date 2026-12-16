//! The virtual folder tree an Immich server is browsed as, and the pure
//! helpers around it (names, dates, JSON rows).  No network here, so all of it
//! is unit-tested.
//!
//! ```text
//! /                       Timeline, Albums, People, Search
//! /Timeline/<yyyy>/<mm>/  the assets of one month (the server's local date)
//! /Archive/<yyyy>/<mm>/   the same for archived assets (hidden from Timeline,
//!                         as in the Immich app); read only
//! /Albums/<album>/        the assets of one album
//! /People/<name>/         the assets of one named person
//! /Search/<query>/        smart (CLIP) search results for <query>
//! ```
//!
//! A file's name is the asset's original file name.  Two assets with the same
//! name in one folder: the first (in the server's order) keeps the plain name,
//! every later one gets ` ~<first 8 of its id>` before the extension, so each
//! name maps back to exactly one asset.

use fs_types::{BPath, FsError, FsErrorKind};
use serde_json::Value;

pub const TIMELINE: &str = "Timeline";
pub const ALBUMS: &str = "Albums";
pub const PEOPLE: &str = "People";
pub const SEARCH: &str = "Search";
pub const ARCHIVE: &str = "Archive";

/// The top-level folders, in the order they are listed.
pub const TOP: [&str; 5] = [TIMELINE, ALBUMS, PEOPLE, SEARCH, ARCHIVE];

/// What one path of the virtual tree is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Root,
    Timeline,
    Year(i32),
    Month(i32, u32),
    Albums,
    /// An album folder, by its (display) name.
    Album(String),
    People,
    Person(String),
    Search,
    Query(String),
    /// `/Archive` and its years and months: archived assets (read only).
    Archive,
    ArchiveYear(i32),
    ArchiveMonth(i32, u32),
    /// A file inside one of the asset folders (`Month`, `Album`, `Person`,
    /// `Query`, `ArchiveMonth`).
    Asset { dir: Box<Node>, name: Vec<u8> },
}

impl Node {
    pub fn is_dir(&self) -> bool {
        !matches!(self, Node::Asset { .. })
    }

    /// A folder whose children are assets.
    pub fn holds_assets(&self) -> bool {
        matches!(self, Node::Month(..) | Node::ArchiveMonth(..) | Node::Album(_) | Node::Person(_) | Node::Query(_))
    }

    /// Where an upload into this folder goes: `Some(Some(album))` into an
    /// album, `Some(None)` into the library only (anywhere under Timeline),
    /// `None` = no uploads here.
    pub fn upload_target(&self) -> Option<Option<String>> {
        match self {
            Node::Album(name) => Some(Some(name.clone())),
            Node::Timeline | Node::Year(_) | Node::Month(..) => Some(None),
            _ => None,
        }
    }
}

fn utf8(seg: &[u8]) -> Result<&str, FsError> {
    std::str::from_utf8(seg).map_err(|_| FsError::invalid_name("an Immich name is UTF-8"))
}

fn not_found(p: &BPath) -> FsError {
    FsError::not_found(p.clone())
}

/// Parse a path of the virtual tree.  Anything that cannot exist is
/// `NotFound` (a year that is not a number, a fourth level under an album…).
pub fn parse(p: &BPath) -> Result<Node, FsError> {
    let segs = p.segments();
    if segs.is_empty() {
        return Ok(Node::Root);
    }
    let top = utf8(&segs[0]).map_err(|_| not_found(p))?;
    let dir = match (top, segs.len()) {
        (TIMELINE, 1) => return Ok(Node::Timeline),
        (TIMELINE, 2) => {
            let y = parse_year(&segs[1]).ok_or_else(|| not_found(p))?;
            return Ok(Node::Year(y));
        }
        (TIMELINE, _) => {
            let y = parse_year(&segs[1]).ok_or_else(|| not_found(p))?;
            let m = parse_month(&segs[2]).ok_or_else(|| not_found(p))?;
            Node::Month(y, m)
        }
        (ALBUMS, 1) => return Ok(Node::Albums),
        (ALBUMS, _) => Node::Album(utf8(&segs[1]).map_err(|_| not_found(p))?.to_string()),
        (PEOPLE, 1) => return Ok(Node::People),
        (PEOPLE, _) => Node::Person(utf8(&segs[1]).map_err(|_| not_found(p))?.to_string()),
        (ARCHIVE, 1) => return Ok(Node::Archive),
        (ARCHIVE, 2) => {
            let y = parse_year(&segs[1]).ok_or_else(|| not_found(p))?;
            return Ok(Node::ArchiveYear(y));
        }
        (ARCHIVE, _) => {
            let y = parse_year(&segs[1]).ok_or_else(|| not_found(p))?;
            let m = parse_month(&segs[2]).ok_or_else(|| not_found(p))?;
            Node::ArchiveMonth(y, m)
        }
        (SEARCH, 1) => return Ok(Node::Search),
        (SEARCH, _) => Node::Query(utf8(&segs[1]).map_err(|_| not_found(p))?.to_string()),
        _ => return Err(not_found(p)),
    };
    // `dir` is an asset folder; the next segment (if any) is a file in it.
    let depth = if matches!(dir, Node::Month(..) | Node::ArchiveMonth(..)) { 3 } else { 2 };
    match segs.len() - depth {
        0 => Ok(dir),
        1 => Ok(Node::Asset { dir: Box::new(dir), name: segs[depth].clone() }),
        _ => Err(not_found(p)),
    }
}

fn parse_year(seg: &[u8]) -> Option<i32> {
    let s = std::str::from_utf8(seg).ok()?;
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_month(seg: &[u8]) -> Option<u32> {
    let s = std::str::from_utf8(seg).ok()?;
    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let m: u32 = s.parse().ok()?;
    (1..=12).contains(&m).then_some(m)
}

/// A folder or file name the tree can hold: no `/`, no NUL, not `.`/`..`,
/// not empty.  A server name that breaks this is made safe, never dropped.
pub fn safe_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c == '/' || c == '\0' { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// `name.ext` -> `name ~abcd1234.ext` (the id's first 8 characters).
pub fn suffixed(name: &str, id: &str) -> String {
    suffixed_len(name, id, 8)
}

fn suffixed_len(name: &str, id: &str, len: usize) -> String {
    let short: String = id.chars().filter(|c| *c != '-').take(len).collect();
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ~{}{}", &name[..dot], short, &name[dot..]),
        _ => format!("{name} ~{short}"),
    }
}

/// Make the names of one folder unique in place: the first occurrence keeps
/// its name, later ones get [`suffixed`].  Names compare exactly (the pane
/// is case-sensitive for network places).
pub fn disambiguate(rows: &mut [Row]) {
    let mut seen = std::collections::HashSet::new();
    for row in rows.iter_mut() {
        if !seen.insert(row.name.clone()) {
            let mut alt = suffixed(&row.name, &row.id);
            // A suffixed name that still collides (same 8-char prefix): use
            // the whole id.
            if seen.contains(&alt) {
                alt = suffixed_len(&row.name, &row.id, usize::MAX);
            }
            row.name = alt;
            seen.insert(row.name.clone());
        }
    }
}

/// One row of a virtual folder: a sub-folder (album, person, month…) or an
/// asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub dir: bool,
    /// Asset, album or person id; empty for plain folders.
    pub id: String,
    pub size: u64,
    pub mtime_ns: Option<i64>,
    pub mime: Option<String>,
    /// Exact asset count when the server reported one (folders only).
    pub count: Option<u64>,
}

impl Row {
    pub fn folder(name: impl Into<String>) -> Row {
        Row { name: name.into(), dir: true, id: String::new(), size: 0, mtime_ns: None, mime: None, count: None }
    }
}

// ---------------------------------------------------------------------------
// dates

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The instant a synthetic Year/Month folder carries: midnight at the start
/// of that day **in `tz`** (the phone's zone in production, see
/// [`folder_time_ns`]).
///
/// UTC midnight showed as 01:00 in CET (round-3 item 8).  These folders are
/// not files and have no time of their own; local midnight shows as 00:00 and
/// keeps the date order.  A zone whose clocks skip midnight (a DST gap) gets
/// the first instant of that day that exists; an ambiguous midnight the
/// earlier one.
pub fn local_midnight_ns<Tz: chrono::TimeZone>(tz: &Tz, y: i32, m: u32, d: u32) -> i64 {
    use chrono::{NaiveDate, NaiveTime};
    let utc = days_from_civil(y as i64, m, d) * 86_400_000_000_000;
    let Some(date) = NaiveDate::from_ymd_opt(y, m, d) else {
        return utc;
    };
    // Midnight, or the first whole hour of the day that exists (DST gap).
    for h in 0..3u32 {
        let naive = date.and_time(NaiveTime::from_hms_opt(h, 0, 0).unwrap_or_default());
        if let Some(t) = tz.from_local_datetime(&naive).earliest() {
            return t.timestamp_nanos_opt().unwrap_or(utc);
        }
    }
    utc
}

/// [`local_midnight_ns`] in the device's own zone (Android: the system time
/// zone setting, read by chrono).
pub fn folder_time_ns(y: i32, m: u32, d: u32) -> i64 {
    local_midnight_ns(&chrono::Local, y, m, d)
}

/// The civil date of a day count (inverse of [`days_from_civil`]).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Parse the ISO-8601 stamps Immich sends (`2026-11-30T22:05:29.000Z`,
/// `2026-11-30T22:05:29+01:00`, `2026-11-01`) to UTC nanoseconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = s.get(r)?;
        if !t.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        t.parse().ok()
    };
    let y = num(0..4)?;
    let mo = num(5..7)? as u32;
    let d = num(8..10)? as u32;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut secs = days_from_civil(y, mo, d) * 86_400;
    let mut nanos = 0i64;
    if b.len() > 10 {
        if b[10] != b'T' && b[10] != b' ' {
            return None;
        }
        let h = num(11..13)?;
        let mi = num(14..16)?;
        let se = num(17..19)?;
        secs += h * 3600 + mi * 60 + se;
        let mut i = 19;
        if b.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let frac = &s[start..i];
            let mut digits: String = frac.chars().take(9).collect();
            while digits.len() < 9 {
                digits.push('0');
            }
            nanos = digits.parse().ok()?;
        }
        match b.get(i) {
            None | Some(b'Z') => {}
            Some(b'+') | Some(b'-') => {
                let sign = if b[i] == b'+' { 1 } else { -1 };
                let oh = num(i + 1..i + 3)?;
                let om = if b.get(i + 3) == Some(&b':') { num(i + 4..i + 6)? } else { num(i + 3..i + 5).unwrap_or(0) };
                secs -= sign * (oh * 3600 + om * 60);
            }
            _ => return None,
        }
    }
    Some(secs * 1_000_000_000 + nanos)
}

/// UTC nanoseconds as `2026-11-30T22:05:29.000Z`.
pub fn format_iso(ns: i64) -> String {
    let secs = ns.div_euclid(1_000_000_000);
    let ms = ns.rem_euclid(1_000_000_000) / 1_000_000;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

/// The `(year, month)` of a stamp's own date text (no time zone math): used
/// for the server's `localDateTime`, which is the date the timeline groups by.
pub fn year_month_of(s: &str) -> Option<(i32, u32)> {
    let y: i32 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') {
        return None;
    }
    let m: u32 = s.get(5..7)?.parse().ok()?;
    (1..=12).contains(&m).then_some((y, m))
}

/// The month after `(y, m)`.
pub fn next_month(y: i32, m: u32) -> (i32, u32) {
    if m == 12 { (y + 1, 1) } else { (y, m + 1) }
}

// ---------------------------------------------------------------------------
// JSON rows

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// One asset (`AssetResponseDto`) as a file row.  `None` for an entry that
/// has no id.
pub fn asset_row(v: &Value) -> Option<Row> {
    let id = s(v, "id")?.to_string();
    let name = safe_name(s(v, "originalFileName").unwrap_or(""), &id);
    let size = v
        .get("exifInfo")
        .and_then(|e| e.get("fileSizeInByte"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mtime_ns = s(v, "fileCreatedAt").and_then(parse_iso);
    let mime = s(v, "originalMimeType").map(str::to_string);
    Some(Row { name, dir: false, id, size, mtime_ns, mime, count: None })
}

/// The assets of a search reply (`{"assets":{"items":[…],"nextPage":…}}`)
/// and the next page, if any.
pub fn search_page(v: &Value) -> (Vec<Value>, Option<String>) {
    let assets = v.get("assets");
    let items = assets
        .and_then(|a| a.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let next = assets.and_then(|a| a.get("nextPage")).and_then(|n| match n {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    (items, next)
}

/// `GET /api/timeline/buckets` -> `(year, month, count)` per month.
pub fn buckets(v: &Value) -> Vec<(i32, u32, u64)> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|b| {
                    let (y, m) = year_month_of(s(b, "timeBucket")?)?;
                    Some((y, m, b.get("count").and_then(Value::as_u64).unwrap_or(0)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /api/albums` -> folder rows (name, id, updatedAt, assetCount).
pub fn album_rows(v: &Value) -> Vec<Row> {
    let mut rows: Vec<Row> = v
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|al| {
                    let id = s(al, "id")?.to_string();
                    Some(Row {
                        name: safe_name(s(al, "albumName").unwrap_or(""), &id),
                        dir: true,
                        mtime_ns: s(al, "updatedAt").and_then(parse_iso),
                        count: al.get("assetCount").and_then(Value::as_u64),
                        id,
                        size: 0,
                        mime: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // Oldest album keeps the plain name: stable while new albums arrive.
    rows.sort_by(|a, b| a.mtime_ns.cmp(&b.mtime_ns).then(a.id.cmp(&b.id)));
    disambiguate(&mut rows);
    rows
}

/// `GET /api/people` -> rows for the **named**, visible people, and whether
/// the server has another page.
pub fn people_rows(v: &Value) -> (Vec<Row>, bool) {
    let rows = v
        .get("people")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let name = s(p, "name")?.trim();
                    if name.is_empty() || p.get("isHidden").and_then(Value::as_bool) == Some(true) {
                        return None;
                    }
                    Some(Row {
                        name: safe_name(name, s(p, "id")?),
                        dir: true,
                        id: s(p, "id")?.to_string(),
                        size: 0,
                        mtime_ns: s(p, "updatedAt").and_then(parse_iso),
                        mime: None,
                        count: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let more = v.get("hasNextPage").and_then(Value::as_bool).unwrap_or(false);
    (rows, more)
}

/// Find `name` among `rows` (exact match).
pub fn find<'a>(rows: &'a [Row], name: &[u8]) -> Option<&'a Row> {
    let name = std::str::from_utf8(name).ok()?;
    rows.iter().find(|r| r.name == name)
}

/// A typed "not supported here" with a reason the pane can show.
pub fn refused(msg: &str) -> FsError {
    FsError::with_message(FsErrorKind::NotSupported, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> BPath {
        BPath::parse(s.as_bytes()).unwrap()
    }

    #[test]
    fn folder_times_are_local_midnight() {
        use chrono::{FixedOffset, Utc};
        // Round-3 item 8: the folder for January 2026 used UTC midnight,
        // which a CET phone shows as 01:00.  In CET it must be 23:00 UTC of
        // the day before, i.e. 00:00 on the phone.
        let cet = FixedOffset::east_opt(3600).unwrap();
        let jan = local_midnight_ns(&cet, 2026, 1, 1);
        assert_eq!(jan, (days_from_civil(2026, 1, 1) * 86_400 - 3600) * 1_000_000_000);
        let cest = FixedOffset::east_opt(7200).unwrap();
        assert_eq!(
            local_midnight_ns(&cest, 2026, 7, 1),
            (days_from_civil(2026, 7, 1) * 86_400 - 7200) * 1_000_000_000
        );
        let west = FixedOffset::west_opt(5 * 3600).unwrap();
        assert_eq!(
            local_midnight_ns(&west, 2026, 7, 1),
            (days_from_civil(2026, 7, 1) * 86_400 + 5 * 3600) * 1_000_000_000
        );
        // UTC is unchanged, and the order of months survives the shift.
        assert_eq!(local_midnight_ns(&Utc, 2026, 1, 1), days_from_civil(2026, 1, 1) * 86_400_000_000_000);
        assert!(local_midnight_ns(&cet, 2026, 2, 1) > jan);
        // The device-zone wrapper gives the same instant as its own zone.
        assert_eq!(folder_time_ns(2026, 3, 1), local_midnight_ns(&chrono::Local, 2026, 3, 1));
    }

    #[test]
    fn tree_paths_parse() {
        assert_eq!(parse(&p("/")).unwrap(), Node::Root);
        assert_eq!(parse(&p("/Timeline")).unwrap(), Node::Timeline);
        assert_eq!(parse(&p("/Timeline/2026")).unwrap(), Node::Year(2026));
        assert_eq!(parse(&p("/Timeline/2026/04")).unwrap(), Node::Month(2026, 4));
        assert_eq!(
            parse(&p("/Timeline/2026/04/a.jpg")).unwrap(),
            Node::Asset { dir: Box::new(Node::Month(2026, 4)), name: b"a.jpg".to_vec() }
        );
        assert_eq!(parse(&p("/Albums/Trip 2024")).unwrap(), Node::Album("Trip 2024".into()));
        assert_eq!(
            parse(&p("/People/Ann/x.mp4")).unwrap(),
            Node::Asset { dir: Box::new(Node::Person("Ann".into())), name: b"x.mp4".to_vec() }
        );
        assert_eq!(parse(&p("/Search/cat on a sofa")).unwrap(), Node::Query("cat on a sofa".into()));
        assert_eq!(parse(&p("/Archive")).unwrap(), Node::Archive);
        assert_eq!(parse(&p("/Archive/2025")).unwrap(), Node::ArchiveYear(2025));
        assert_eq!(
            parse(&p("/Archive/2025/12/b.jpg")).unwrap(),
            Node::Asset { dir: Box::new(Node::ArchiveMonth(2025, 12)), name: b"b.jpg".to_vec() }
        );
        for bad in ["/Nope", "/Timeline/26", "/Timeline/2026/13", "/Timeline/2026/4",
                    "/Albums/a/b/c", "/Timeline/2026/04/a/b", "/Search/q/x/y",
                    "/Archive/25", "/Archive/2025/00", "/Archive/2025/12/a/b"] {
            assert!(parse(&p(bad)).unwrap_err().is_not_found(), "{bad}");
        }
    }

    #[test]
    fn upload_targets() {
        assert_eq!(Node::Album("A".into()).upload_target(), Some(Some("A".into())));
        assert_eq!(Node::Month(2026, 1).upload_target(), Some(None));
        assert_eq!(Node::Timeline.upload_target(), Some(None));
        assert_eq!(Node::Root.upload_target(), None);
        assert_eq!(Node::Person("x".into()).upload_target(), None);
        assert_eq!(Node::Query("x".into()).upload_target(), None);
        // The archive is read only: an upload there would have to change an
        // asset's visibility on the server.
        assert_eq!(Node::Archive.upload_target(), None);
        assert_eq!(Node::ArchiveMonth(2025, 1).upload_target(), None);
    }

    #[test]
    fn names_are_made_safe_and_unique() {
        assert_eq!(safe_name("a/b", "id"), "a_b");
        assert_eq!(safe_name("  ", "id"), "id");
        assert_eq!(safe_name("..", "id"), "id");
        assert_eq!(suffixed("IMG_1.jpg", "de2ce4ac-8480"), "IMG_1 ~de2ce4ac.jpg");
        assert_eq!(suffixed("README", "abc"), "README ~abc");
        assert_eq!(suffixed(".hidden", "abcdef12"), ".hidden ~abcdef12");
        let mut rows = vec![
            Row { id: "aaaa1111-x".into(), ..Row::folder("IMG.jpg") },
            Row { id: "bbbb2222-y".into(), ..Row::folder("IMG.jpg") },
            Row { id: "cccc3333-z".into(), ..Row::folder("other.jpg") },
            Row { id: "bbbb2222-q".into(), ..Row::folder("IMG.jpg") },
        ];
        disambiguate(&mut rows);
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["IMG.jpg", "IMG ~bbbb2222.jpg", "other.jpg", "IMG ~bbbb2222q.jpg"]);
        assert_eq!(find(&rows, b"IMG ~bbbb2222.jpg").unwrap().id, "bbbb2222-y");
        assert!(find(&rows, b"missing").is_none());
    }

    #[test]
    fn dates_roundtrip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(civil_from_days(days_from_civil(1899, 12, 31)), (1899, 12, 31));
        let ns = parse_iso("2026-11-30T22:05:29.000Z").unwrap();
        assert_eq!(format_iso(ns), "2026-11-30T22:05:29.000Z");
        assert_eq!(parse_iso("2026-11-30T23:05:29+01:00"), Some(ns));
        assert_eq!(parse_iso("2026-11-30T22:05:29.5Z").unwrap() - ns, 500_000_000);
        assert_eq!(parse_iso("2026-11-01").unwrap(), days_from_civil(2026, 11, 1) * 86_400_000_000_000);
        assert!(parse_iso("garbage").is_none());
        assert!(parse_iso("2026-13-01").is_none());
        assert_eq!(year_month_of("2026-04-01T00:00:00.000Z"), Some((2026, 4)));
        assert_eq!(next_month(2026, 12), (2027, 1));
    }

    #[test]
    fn json_rows() {
        let v: Value = serde_json::from_str(
            r#"{"id":"de2c","originalFileName":"P.jpg","originalMimeType":"image/jpeg",
                "fileCreatedAt":"2026-11-30T22:05:29.000Z","exifInfo":{"fileSizeInByte":734121}}"#,
        )
        .unwrap();
        let r = asset_row(&v).unwrap();
        assert_eq!((r.name.as_str(), r.size, r.dir), ("P.jpg", 734121, false));
        assert_eq!(r.mime.as_deref(), Some("image/jpeg"));
        assert!(r.mtime_ns.is_some());

        let b: Value = serde_json::from_str(
            r#"[{"timeBucket":"2026-12-01","count":48},{"timeBucket":"2025-01-01","count":3}]"#,
        )
        .unwrap();
        assert_eq!(buckets(&b), vec![(2026, 12, 48), (2025, 1, 3)]);

        let a: Value = serde_json::from_str(
            r#"[{"id":"2","albumName":"Camera","updatedAt":"2026-02-01T00:00:00Z","assetCount":5},
                {"id":"1","albumName":"Camera","updatedAt":"2026-01-01T00:00:00Z","assetCount":7},
                {"id":"3","albumName":"a/b"}]"#,
        )
        .unwrap();
        let rows = album_rows(&a);
        let names: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.id.as_str())).collect();
        assert_eq!(names, [("a_b", "3"), ("Camera", "1"), ("Camera ~2", "2")]);

        let pp: Value = serde_json::from_str(
            r#"{"people":[{"id":"p1","name":"Ann","isHidden":false},{"id":"p2","name":""},
                {"id":"p3","name":"Hid","isHidden":true}],"hasNextPage":true}"#,
        )
        .unwrap();
        let (rows, more) = people_rows(&pp);
        assert!(more);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Ann");

        let sp: Value = serde_json::from_str(r#"{"assets":{"items":[{"id":"x"}],"nextPage":"2"}}"#).unwrap();
        let (items, next) = search_page(&sp);
        assert_eq!((items.len(), next.as_deref()), (1, Some("2")));
        let sp: Value = serde_json::from_str(r#"{"assets":{"items":[],"nextPage":null}}"#).unwrap();
        assert_eq!(search_page(&sp).1, None);
    }
}
