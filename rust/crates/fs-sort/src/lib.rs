//! `fs-sort`: the automatic file sorter from design 03 section 7.
//!
//! Pure rule model and matching, destination templates, a plan that is also the
//! dry run (including in-plan name reservation), execution as ONE job of the
//! step-1 engine with a per-item source-unchanged re-check and a journal written
//! as each item completes, undo, and a sort-on-arrival tracker on top of
//! fs-local's inotify watcher.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{Datelike, FixedOffset, TimeZone, Timelike};
use fs_backend::{Backend, CancelToken, OpCtx, Registry};
use fs_jobs::{
    ExpectedFile, JobEngine, JobSpec, RunEvent, RunItem, RunOp, RunOutcome, RunSink,
    SortConflict,
};
use fs_types::{BPath, FsError, Location, RootSpec};
use serde::{Deserialize, Serialize};

mod overlap;
mod treewatch;
pub use overlap::{overlaps, Overlap};
pub use treewatch::{WatchStatus, WATCH_LIMIT};

pub type RuleId = u64;

// ---------------------------------------------------------------------------
// Rule model (7.1)

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SortRule {
    pub id: RuleId,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub sources: Vec<SourceSpec>,
    pub action: Action,
    #[serde(default)]
    pub matcher: Matcher,
    #[serde(default)]
    pub conflict: ConflictPolicy,
    #[serde(default)]
    pub triggers: Triggers,
    #[serde(default = "one")]
    pub schema_version: u32,
}

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SourceSpec {
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default = "default_depth")]
    pub max_depth: u8,
}
fn default_depth() -> u8 {
    32
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Action {
    Move { dest: DestSpec },
    Copy { dest: DestSpec },
    Delete,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DestSpec {
    pub root: String,
    #[serde(default = "flat")]
    pub template: String,
    #[serde(default)]
    pub mirror_source_subdirs: bool,
}
fn flat() -> String {
    String::new()
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    #[default]
    Skip,
    Overwrite,
    RenameSuffix,
    SkipIfIdentical,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Matcher {
    #[serde(default)]
    pub extensions: ExtSet,
    #[serde(default)]
    pub kinds: BTreeSet<Kind>,
    #[serde(default)]
    pub name: Option<NamePattern>,
    #[serde(default)]
    pub exclude: Vec<NamePattern>,
    /// Folders left out of the walk (FilePipe's `folder/` exclude lines,
    /// stored without the trailing `/`): a pattern starting with `/` or
    /// holding a `/` matches the folder's path relative to the source root,
    /// any other matches the folder's own name at any depth.  Globs match
    /// whole (case-insensitive); a regex matches anywhere.  A file below an
    /// excluded folder is rejected as `Excluded`.
    #[serde(default)]
    pub exclude_dirs: Vec<NamePattern>,
    #[serde(default)]
    pub min_size: Option<u64>,
    #[serde(default)]
    pub max_size: Option<u64>,
    #[serde(default)]
    pub min_age_days: Option<u32>,
    #[serde(default)]
    pub max_age_days: Option<u32>,
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default = "yes")]
    pub skip_incomplete: bool,
}

impl Default for Matcher {
    fn default() -> Self {
        Matcher {
            extensions: ExtSet::Any,
            kinds: BTreeSet::new(),
            name: None,
            exclude: Vec::new(),
            exclude_dirs: Vec::new(),
            min_size: None,
            max_size: None,
            min_age_days: None,
            max_age_days: None,
            include_hidden: false,
            skip_incomplete: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub enum ExtSet {
    #[default]
    Any,
    NoExt,
    Set(BTreeSet<String>),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Apk,
    Other,
}

/// Name patterns.  `Globs` match the whole name (`*`, `?`, case-insensitive);
/// a regex matches anywhere in the name (case-insensitive), like FilePipe.
/// `Regex` is the single expression older rules stored; `Regexes` is one per
/// line (any of them may match).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum NamePattern {
    Globs(Vec<String>),
    Regex(String),
    Regexes(Vec<String>),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Triggers {
    #[serde(default)]
    pub on_arrival: Option<ArrivalCfg>,
    #[serde(default)]
    pub shortcut: bool,
    /// The rule list's main button runs the rule at once (plan + run in one
    /// go) instead of opening the preview.  App behaviour only; kept in the
    /// rule so it travels with an export.
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary_run: bool,
    /// Runs by itself at set times (the app's alarm; preview + run in one go
    /// under the on-arrival safety rules: Delete into the trash, journal +
    /// Undo, files undone by hand left alone).  Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
}

/// When a scheduled rule runs.  Times of day are minutes after local
/// midnight (0..1440); weekdays 1 = Monday … 7 = Sunday (ISO).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Schedule {
    EveryHours { hours: u16 },
    Daily { minute: u16 },
    Weekly { days: Vec<u8>, minute: u16 },
}

/// Longest "every N hours" (a week).
pub const SCHEDULE_MAX_HOURS: u16 = 168;

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArrivalCfg {
    #[serde(default = "quiet_default")]
    pub quiet_ms: u32,
    #[serde(default = "settle_default")]
    pub settle_checks: u8,
}
fn quiet_default() -> u32 {
    2000
}
fn settle_default() -> u8 {
    2
}

// ---------------------------------------------------------------------------
// Pure matching (7.2)

pub fn extension_of(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let dot = bytes.iter().rposition(|b| *b == b'.')?;
    if dot == 0 || dot + 1 == bytes.len() {
        return None;
    }
    // A dotfile like `.config.json` has `json`; `.gitignore` has none.
    Some(name[dot + 1..].to_ascii_lowercase())
}

pub fn kind_of(ext: Option<&str>) -> Kind {
    let Some(e) = ext else { return Kind::Other };
    match e {
        "jpg" | "jpeg" | "png" | "gif" | "heic" | "heif" | "webp" | "bmp" | "tiff" | "avif" => {
            Kind::Image
        }
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "3gp" | "ts" | "m4v" => Kind::Video,
        "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" | "wav" => Kind::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "txt"
        | "md" | "csv" | "json" | "xml" | "html" => Kind::Document,
        "zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" => Kind::Archive,
        "apk" | "apks" => Kind::Apk,
        _ => Kind::Other,
    }
}

#[derive(Clone, Debug)]
pub struct FileFacts {
    pub name: String,
    pub rel_path: String,
    pub size: u64,
    pub mtime: SystemTime,
    pub hidden_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchVerdict {
    Match,
    Reject(RejectReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    Hidden,
    Incomplete,
    Extension,
    Kind,
    Name,
    Excluded,
    Size,
    Age,
    InvalidPattern,
}

pub struct CompiledMatcher {
    pub include_hidden: bool,
    pub skip_incomplete: bool,
    extensions: ExtSet,
    kinds: BTreeSet<Kind>,
    name_globs: Vec<String>,
    /// Empty = no regex restriction; otherwise any one must match.
    name_regexes: Vec<regex::Regex>,
    exclude_globs: Vec<String>,
    exclude_regexes: Vec<regex::Regex>,
    exclude_dirs: Vec<DirPattern>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    min_age_ms: Option<u64>,
    max_age_ms: Option<u64>,
}

/// One compiled folder-exclude pattern.
struct DirPattern {
    glob: Option<String>,
    regex: Option<regex::Regex>,
    /// Match the folder's path below the source root, not only its name.
    relative: bool,
}

impl DirPattern {
    fn hit(&self, rel_dir: &str) -> bool {
        let target = if self.relative {
            rel_dir
        } else {
            rel_dir.rsplit('/').next().unwrap_or(rel_dir)
        };
        match (&self.glob, &self.regex) {
            (Some(g), _) => glob_match(&target.to_lowercase(), g),
            (None, Some(re)) => re.is_match(target),
            (None, None) => false,
        }
    }
}

fn compile_dir_pattern(raw: &str, regex: bool) -> Result<Option<DirPattern>, MatchError> {
    // Only the line terminator goes; spaces are part of the pattern.  A line
    // that names no folder (blank, or only `/`) is an error, never ignored.
    let p = pattern_line(raw).trim_end_matches('/');
    let anchored = p.starts_with('/');
    let body = p.trim_start_matches('/');
    if body.trim().is_empty() {
        return Err(MatchError(format!("a folder line names no folder: {raw:?}")));
    }
    let relative = anchored || body.contains('/');
    Ok(Some(if regex {
        DirPattern { glob: None, regex: Some(compile_regex(body)?), relative }
    } else {
        DirPattern { glob: Some(body.to_lowercase()), regex: None, relative }
    }))
}

pub fn compile(m: &Matcher) -> Result<CompiledMatcher, MatchError> {
    let (name_globs, name_regexes) = compile_pattern(m.name.as_ref())?;
    // Every exclude entry adds to the exclusions; globs and regexes may mix.
    let mut exclude_globs = Vec::new();
    let mut exclude_regexes = Vec::new();
    for p in &m.exclude {
        let (g, r) = compile_pattern(Some(p))?;
        exclude_globs.extend(g);
        exclude_regexes.extend(r);
    }
    let mut exclude_dirs = Vec::new();
    for p in &m.exclude_dirs {
        let (list, regex): (Vec<&String>, bool) = match p {
            NamePattern::Globs(g) => (g.iter().collect(), false),
            NamePattern::Regex(r) => (vec![r], true),
            NamePattern::Regexes(r) => (r.iter().collect(), true),
        };
        for raw in list {
            if let Some(d) = compile_dir_pattern(raw, regex)? {
                exclude_dirs.push(d);
            }
        }
    }
    Ok(CompiledMatcher {
        include_hidden: m.include_hidden,
        skip_incomplete: m.skip_incomplete,
        extensions: m.extensions.clone(),
        kinds: m.kinds.clone(),
        name_globs,
        name_regexes,
        exclude_globs,
        exclude_regexes,
        exclude_dirs,
        min_size: m.min_size,
        max_size: m.max_size,
        min_age_ms: m.min_age_days.map(|d| d as u64 * 86_400_000),
        max_age_ms: m.max_age_days.map(|d| d as u64 * 86_400_000),
    })
}

impl CompiledMatcher {
    /// True when the folder at `rel_dir` (path below the source root, no
    /// leading `/`) is excluded by a folder pattern: the walk does not enter it.
    pub fn excludes_dir(&self, rel_dir: &str) -> bool {
        !rel_dir.is_empty() && self.exclude_dirs.iter().any(|d| d.hit(rel_dir))
    }

    /// True when any folder on the way from the source root to the file at
    /// `rel_path` is excluded.
    pub fn excludes_path(&self, rel_path: &str) -> bool {
        if self.exclude_dirs.is_empty() {
            return false;
        }
        let mut end = 0usize;
        while let Some(i) = rel_path[end..].find('/') {
            let dir = &rel_path[..end + i];
            if self.excludes_dir(dir) {
                return true;
            }
            end += i + 1;
        }
        false
    }
}

fn compile_regex(p: &str) -> Result<regex::Regex, MatchError> {
    regex::RegexBuilder::new(p)
        .case_insensitive(true)
        .build()
        .map_err(|e| MatchError(e.to_string()))
}

/// A pattern line without its line terminator; nothing else is trimmed
/// (`^ ` stays `^ `: a name starting with a space).
fn pattern_line(raw: &str) -> &str {
    raw.trim_end_matches(['\r', '\n'])
}

/// A line of spaces only cannot be told from an empty one in the editor,
/// and as a pattern it would quietly match (or exclude) every name holding a
/// space: refused.
fn blank_line_error(raw: &str) -> MatchError {
    MatchError(format!("a pattern line holds only spaces: {raw:?}"))
}

fn compile_pattern(
    p: Option<&NamePattern>,
) -> Result<(Vec<String>, Vec<regex::Regex>), MatchError> {
    match p {
        None => Ok((Vec::new(), Vec::new())),
        Some(NamePattern::Globs(g)) => {
            let mut out = Vec::new();
            for raw in g {
                let line = pattern_line(raw);
                if line.trim().is_empty() {
                    return Err(blank_line_error(raw));
                }
                out.push(line.to_string());
            }
            Ok((out, Vec::new()))
        }
        Some(NamePattern::Regex(r)) => Ok((Vec::new(), vec![compile_regex(r)?])),
        Some(NamePattern::Regexes(rs)) => {
            let mut out = Vec::new();
            for raw in rs {
                let line = pattern_line(raw);
                if line.is_empty() {
                    continue;
                }
                if line.trim().is_empty() {
                    return Err(blank_line_error(raw));
                }
                out.push(compile_regex(line)?);
            }
            Ok((Vec::new(), out))
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatchError(pub String);

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for MatchError {}

pub fn matches(cm: &CompiledMatcher, f: &FileFacts, now: SystemTime) -> MatchVerdict {
    use MatchVerdict::{Match, Reject};
    if f.hidden_path && !cm.include_hidden {
        return Reject(RejectReason::Hidden);
    }
    if cm.skip_incomplete && is_incomplete_name(&f.name) {
        return Reject(RejectReason::Incomplete);
    }
    let ext = extension_of(&f.name);
    match &cm.extensions {
        ExtSet::Any => {}
        ExtSet::NoExt => {
            if ext.is_some() {
                return Reject(RejectReason::Extension);
            }
        }
        ExtSet::Set(set) => {
            let Some(e) = &ext else {
                return Reject(RejectReason::Extension);
            };
            if !set.iter().any(|s| s.eq_ignore_ascii_case(e)) {
                return Reject(RejectReason::Extension);
            }
        }
    }
    if !cm.kinds.is_empty() && !cm.kinds.contains(&kind_of(ext.as_deref())) {
        return Reject(RejectReason::Kind);
    }
    if !cm.name_globs.is_empty()
        && !cm
            .name_globs
            .iter()
            .any(|g| glob_match(&f.name.to_lowercase(), &g.to_lowercase()))
    {
        return Reject(RejectReason::Name);
    }
    if !cm.name_regexes.is_empty() && !cm.name_regexes.iter().any(|re| re.is_match(&f.name)) {
        return Reject(RejectReason::Name);
    }
    for g in &cm.exclude_globs {
        if glob_match(&f.name.to_lowercase(), &g.to_lowercase()) {
            return Reject(RejectReason::Excluded);
        }
    }
    if cm.exclude_regexes.iter().any(|re| re.is_match(&f.name)) {
        return Reject(RejectReason::Excluded);
    }
    if cm.excludes_path(&f.rel_path) {
        return Reject(RejectReason::Excluded);
    }
    if let Some(min) = cm.min_size {
        if f.size < min {
            return Reject(RejectReason::Size);
        }
    }
    if let Some(max) = cm.max_size {
        if f.size > max {
            return Reject(RejectReason::Size);
        }
    }
    let age_ms = now.duration_since(f.mtime).map(|d| d.as_millis() as u64).unwrap_or(0);
    if let Some(min) = cm.min_age_ms {
        if age_ms < min {
            return Reject(RejectReason::Age);
        }
    }
    if let Some(max) = cm.max_age_ms {
        if age_ms > max {
            return Reject(RejectReason::Age);
        }
    }
    Match
}

/// Glob matching, anchored, case-insensitive (callers lowercase).
pub fn glob_match(name: &str, pattern: &str) -> bool {
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ni, mut pi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            ni += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn is_incomplete_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const SUFFIXES: &[&str] = &[
        ".crdownload",
        ".part",
        ".partial",
        ".tmp",
        ".temp",
        ".download",
        ".opdownload",
        ".!ut",
        ".aria2",
        ".filepart",
    ];
    if SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return true;
    }
    if lower == ".nomedia" || lower.starts_with("~$") {
        return true;
    }
    // MediaStore pending/trash names: .pending-<digits>-*, .trashed-<digits>-*
    for prefix in [".pending-", ".trashed-"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 && rest[digits..].starts_with('-') {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Destination templates

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError(pub String);

impl std::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for TemplateError {}

/// The local UTC offset in force at `t` (DST-aware: a July file gets the
/// summer offset even when planned in winter).  UTC if the zone is unknown.
pub fn local_offset_at(t: SystemTime) -> FixedOffset {
    let secs = match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    chrono::Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|d| *d.offset())
        .unwrap_or_else(|| FixedOffset::east_opt(0).unwrap())
}

pub fn render_dest(
    dest: &DestSpec,
    f: &FileFacts,
    src_root: &str,
    tz: &FixedOffset,
) -> Result<Vec<String>, TemplateError> {
    let mut segments = Vec::new();
    let mtime: chrono::DateTime<FixedOffset> = {
        let secs = f
            .mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        tz.timestamp_opt(secs, 0).single().unwrap_or_else(|| {
            tz.timestamp_opt(0, 0).single().unwrap()
        })
    };
    let ext = extension_of(&f.name).unwrap_or_default();
    let kind = format!("{:?}", kind_of(extension_of(&f.name).as_deref())).to_lowercase();
    let source = Path::new(src_root)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mirror: Vec<String> = Path::new(&f.rel_path)
        .parent()
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .filter(|s| !s.is_empty() && s != "." && s != "..")
                .collect()
        })
        .unwrap_or_default();

    if dest.mirror_source_subdirs {
        segments.extend(mirror.clone());
    }
    if !dest.template.is_empty() {
        if dest.template.starts_with('/') || dest.template.starts_with('\\') {
            return Err(TemplateError("template is absolute".into()));
        }
        for part in dest.template.split('/') {
            if part.is_empty() {
                continue;
            }
            if part == ".." || part == "." {
                return Err(TemplateError("template segment is dot/dotdot".into()));
            }
            if part == "{rel_dir}" {
                segments.extend(mirror.clone());
                continue;
            }
            let mut rendered = part.to_string();
            rendered = rendered.replace("{year}", &format!("{:04}", mtime.year()));
            rendered = rendered.replace("{month}", &format!("{:02}", mtime.month()));
            rendered = rendered.replace("{month:02}", &format!("{:02}", mtime.month()));
            rendered = rendered.replace("{day}", &format!("{:02}", mtime.day()));
            rendered = rendered.replace("{day:02}", &format!("{:02}", mtime.day()));
            rendered = rendered.replace("{hour}", &format!("{:02}", mtime.hour()));
            rendered = rendered.replace("{ext}", &ext);
            rendered = rendered.replace("{kind}", &kind);
            rendered = rendered.replace("{source}", &source);
            if rendered.contains('{') && rendered.contains('}') {
                return Err(TemplateError(format!("unknown placeholder in {part}")));
            }
            if rendered.starts_with('/') || rendered.contains('\0') {
                return Err(TemplateError("template produced an absolute/NUL path".into()));
            }
            if rendered == ".." {
                return Err(TemplateError("template produced ..".into()));
            }
            segments.push(rendered);
        }
    }
    if segments.iter().any(|s| s == ".." || s.is_empty()) {
        return Err(TemplateError("template produced an empty or .. segment".into()));
    }
    Ok(segments)
}

// ---------------------------------------------------------------------------
// Conflicts and plan

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictOutcome {
    Proceed(PathBuf),
    Overwrite(PathBuf),
    Skip(PathBuf),
}

/// Case-folded reservation key: `/storage/emulated/0` is casefolded FUSE, so
/// `IMG.JPG` and `img.jpg` are the same name there.  Folding every platform is
/// conservative and prevents the data loss D1 describes.
fn fold_path(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

pub fn resolve_conflict(
    policy: ConflictPolicy,
    wanted: &Path,
    exists: impl Fn(&Path) -> bool,
    reserved: &HashSet<PathBuf>,
) -> ConflictOutcome {
    let in_plan = reserved.contains(&fold_path(wanted));
    let on_disk = exists(wanted);
    let taken = |p: &Path| exists(p) || reserved.contains(&fold_path(p));
    if !in_plan && !on_disk {
        return ConflictOutcome::Proceed(wanted.to_path_buf());
    }
    match policy {
        ConflictPolicy::Skip => ConflictOutcome::Skip(wanted.to_path_buf()),
        // The executor compares the two files; plan keeps the item alive.
        ConflictPolicy::SkipIfIdentical => ConflictOutcome::Proceed(wanted.to_path_buf()),
        // A name already taken by an earlier item of this same run must never
        // become an overwrite: that would destroy the first moved file.
        ConflictPolicy::Overwrite if !in_plan => ConflictOutcome::Overwrite(wanted.to_path_buf()),
        ConflictPolicy::Overwrite | ConflictPolicy::RenameSuffix => {
            let name = wanted
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let (stem, ext) = split_suffix(&name);
            let mut n = 1u32;
            loop {
                let candidate = wanted.with_file_name(format!("{stem} ({n}){ext}"));
                if !taken(&candidate) {
                    return ConflictOutcome::Proceed(candidate);
                }
                n = n.saturating_add(1);
                if n == u32::MAX {
                    return ConflictOutcome::Skip(wanted.to_path_buf());
                }
            }
        }
    }
}

fn split_suffix(name: &str) -> (String, String) {
    let bytes = name.as_bytes();
    match bytes.iter().rposition(|b| *b == b'.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

#[derive(Debug, Clone)]
pub struct ListedFile {
    pub path: String,
    pub rel_path: String,
    pub size: u64,
    pub mtime: SystemTime,
    pub mtime_ns: Option<i64>,
    pub hidden: bool,
    pub key: Option<fs_types::FileKey>,
}

pub trait DestView {
    fn exists(&self, path: &Path) -> bool;
}

pub struct FsDestView {
    pub paths: HashSet<PathBuf>,
}

impl DestView for FsDestView {
    fn exists(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }
}
#[derive(Debug, Clone)]
pub struct PlanItem {
    pub src: String,
    pub dst: String,
    pub size: u64,
    pub mtime_ns: Option<i64>,
    pub key: Option<fs_types::FileKey>,
    pub conflict: ConflictOutcome,
}

#[derive(Debug, Default, Clone)]
pub struct Plan {
    pub items: Vec<PlanItem>,
    pub rejected: Vec<(String, RejectReason)>,
    pub warnings: Vec<String>,
    pub created_dirs: Vec<String>,
    pub dest_roots: Vec<String>,
    /// Set when a Delete rule was planned into a trash folder: every item is
    /// then a move into it (`execute` journals op `trash`, undo restores it).
    pub trash: Option<String>,
}

pub fn plan(
    rule: &SortRule,
    listing: &[ListedFile],
    dest_view: &dyn DestView,
    now: SystemTime,
) -> Result<Plan, MatchError> {
    plan_inner(rule, listing, dest_view, now, None)
}

/// Plan a rule whose Delete action moves files into `trash` instead of
/// removing them: each file goes to `trash/<source folder name>/<path below
/// the source>`, names made unique (rename-suffix) so nothing in the trash is
/// ever replaced.  Move and Copy rules plan exactly as [`plan`].
pub fn plan_to_trash(
    rule: &SortRule,
    listing: &[ListedFile],
    dest_view: &dyn DestView,
    now: SystemTime,
    trash: &str,
) -> Result<Plan, MatchError> {
    let all = vec![trash.to_string(); rule.sources.len().max(1)];
    plan_to_trashes(rule, listing, dest_view, now, &all)
}

/// [`plan_to_trash`] with one trash run folder per source (`trashes[i]` for
/// `rule.sources[i]`): a Delete is a rename into the trash on the file's own
/// volume, so a rule whose sources lie on different volumes (internal
/// storage and an SD card) has one trash folder on each.
pub fn plan_to_trashes(
    rule: &SortRule,
    listing: &[ListedFile],
    dest_view: &dyn DestView,
    now: SystemTime,
    trashes: &[String],
) -> Result<Plan, MatchError> {
    if trashes.len() != rule.sources.len().max(1) {
        return Err(MatchError("one trash folder per source is required".into()));
    }
    let mut clean: Vec<String> = Vec::with_capacity(trashes.len());
    for trash in trashes {
        let t = normalize_rule_path(trash);
        if trash.trim().is_empty() || t == "/" || has_dotdot(trash) {
            return Err(MatchError("the trash folder is not a usable path".into()));
        }
        // A source inside a trash is never sorted.  A trash inside a source
        // is fine only under a `.blazer-trash` folder, which listings skip.
        let in_trash_dir = t.split('/').any(|c| c == TRASH_DIR);
        if rule.sources.iter().any(|s| {
            let src = normalize_rule_path(&s.path);
            is_under(&src, &t) || (is_under(&t, &src) && !in_trash_dir)
        }) {
            return Err(MatchError("the trash folder overlaps a source".into()));
        }
        clean.push(trash.trim_end_matches('/').to_string());
    }
    plan_inner(rule, listing, dest_view, now, Some(&clean))
}

/// The hidden trash folder at the top of each volume.
pub const TRASH_DIR: &str = ".blazer-trash";

/// Trashed runs older than this are removed for good by [`expire_trash`].
pub const TRASH_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// The trash root for files under `source`: `<volume>/.blazer-trash`, on the
/// same volume so a Delete is a plain rename.  The volume is recognised by its
/// Android spelling (`/sdcard`, `/storage/self/primary`, `/storage/emulated/N`,
/// `/storage/XXXX-XXXX`), kept in the source's own spelling; anything else is
/// the mount point found by walking up while `st_dev` stays the same.
pub fn volume_trash(source: &str) -> Option<PathBuf> {
    let src = source.trim().trim_end_matches('/');
    if !src.starts_with('/') || has_dotdot(src) {
        return None;
    }
    let comps: Vec<&str> = src.split('/').filter(|c| !c.is_empty()).collect();
    let root: Option<String> = match comps.as_slice() {
        ["sdcard", ..] => Some("/sdcard".into()),
        ["storage", "self", "primary", ..] => Some("/storage/self/primary".into()),
        ["storage", "emulated", n, ..] => Some(format!("/storage/emulated/{n}")),
        ["storage", id, ..] if *id != "emulated" && *id != "self" => Some(format!("/storage/{id}")),
        _ => None,
    };
    let root = match root {
        Some(r) => PathBuf::from(r),
        None => {
            use std::os::unix::fs::MetadataExt;
            let mut cur = PathBuf::from(src);
            let dev = std::fs::metadata(&cur).ok()?.dev();
            while let Some(parent) = cur.parent() {
                match std::fs::metadata(parent) {
                    Ok(m) if m.dev() == dev => cur = parent.to_path_buf(),
                    _ => break,
                }
            }
            cur
        }
    };
    if root == Path::new("/") {
        return None;
    }
    Some(root.join(TRASH_DIR))
}

/// Creates a trash root with a `.nomedia` file (galleries skip the folder).
pub fn prepare_trash(root: &Path) -> Result<(), FsError> {
    std::fs::create_dir_all(root).map_err(|e| FsError::from_io(&e, None))?;
    let marker = root.join(".nomedia");
    if !marker.exists() {
        std::fs::write(&marker, b"").map_err(|e| FsError::from_io(&e, None))?;
    }
    Ok(())
}

/// The trash root of every source of a Delete rule, index-aligned with
/// `rule.sources`: `resolve` maps a source to its volume's trash root
/// ([`volume_trash`] in the app); each root is prepared ([`prepare_trash`]).
/// Two spellings of one folder (`/sdcard/.blazer-trash` and
/// `/storage/emulated/0/.blazer-trash`) become one root (the first spelling),
/// so usage is never counted twice.  An error when a source has no trash.
pub fn trash_roots_for(
    rule: &SortRule,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<Vec<PathBuf>, FsError> {
    use std::os::unix::fs::MetadataExt;
    let mut seen: Vec<((u64, u64), PathBuf)> = Vec::new();
    let mut out = Vec::with_capacity(rule.sources.len());
    for src in &rule.sources {
        let root = resolve(&src.path).ok_or_else(|| {
            FsError::with_message(
                fs_types::FsErrorKind::NotSupported,
                format!("no trash folder for the volume of {}", src.path),
            )
        })?;
        prepare_trash(&root)?;
        let id = std::fs::metadata(&root).map(|m| (m.dev(), m.ino())).map_err(|e| FsError::from_io(&e, None))?;
        match seen.iter().find(|(k, _)| *k == id) {
            Some((_, first)) => out.push(first.clone()),
            None => {
                seen.push((id, root.clone()));
                out.push(root);
            }
        }
    }
    Ok(out)
}

/// Every trash root a journal's trash runs used (the parent of each run's
/// `trash/<run id>` destination), including an old in-app trash, so usage,
/// Empty trash and expiry reach every volume and older runs stay undoable.
pub fn trash_roots_from_journal(journal: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(journal) else {
        return Vec::new();
    };
    let mut trash_runs: HashSet<u64> = HashSet::new();
    let mut starts: Vec<(u64, Vec<String>)> = Vec::new();
    for line in text.lines() {
        match serde_json::from_str::<JournalLine>(line) {
            Ok(JournalLine::Start(h)) => starts.push((h.run_id, h.dest_roots)),
            Ok(JournalLine::Intent { run_id, op, kept, .. }) | Ok(JournalLine::Done { run_id, op, kept, .. })
                if op == "trash" || kept.is_some() =>
            {
                // a Delete run's trash, or the files a Replace run kept
                trash_runs.insert(run_id);
            }
            _ => {}
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for (id, dests) in starts {
        if !trash_runs.contains(&id) {
            continue;
        }
        for d in dests {
            let p = PathBuf::from(&d);
            if p.file_name().map(|n| n == id.to_string().as_str()).unwrap_or(false) {
                if let Some(parent) = p.parent() {
                    if !roots.iter().any(|r| r == parent) {
                        roots.push(parent.to_path_buf());
                    }
                }
            }
        }
    }
    // One folder under two spellings (`/sdcard/…`, `/storage/emulated/0/…`)
    // is one root, so usage is not counted twice.  A root that cannot be
    // looked up now (volume unmounted) stays by its spelling.
    use std::os::unix::fs::MetadataExt;
    let mut ids: Vec<(u64, u64)> = Vec::new();
    roots.retain(|r| match std::fs::metadata(r) {
        Ok(m) => {
            let id = (m.dev(), m.ino());
            if ids.contains(&id) {
                false
            } else {
                ids.push(id);
                true
            }
        }
        Err(_) => true,
    });
    roots
}

/// Files and bytes in the given trash roots (`.nomedia` not counted).
pub fn trash_usage(roots: &[PathBuf]) -> (u64, u64) {
    fn walk(p: &Path, acc: &mut (u64, u64)) {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                walk(&e.path(), acc);
            } else if e.file_name() != ".nomedia" {
                acc.0 += 1;
                acc.1 += m.len();
            }
        }
    }
    let mut acc = (0, 0);
    for r in roots {
        walk(r, &mut acc);
    }
    acc
}

/// Removes trashed runs for good: every run folder (`<run id>`, a
/// millisecond time) older than `max_age` at `now`, or all of them when
/// `max_age` is None (Empty trash).  The root and its `.nomedia` stay; an old
/// in-app trash root left empty is removed.  Returns the run folders removed.
pub fn expire_trash(roots: &[PathBuf], now: SystemTime, max_age: Option<Duration>) -> usize {
    expire_trash_except(roots, now, max_age, &HashSet::new())
}

/// [`expire_trash`] that leaves the run folders named in `keep` alone.
fn expire_trash_except(roots: &[PathBuf], now: SystemTime, max_age: Option<Duration>, keep: &HashSet<u64>) -> usize {
    let now_ms = now.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let mut removed = 0;
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(run_ms) = name.parse::<u64>() else { continue };
            if keep.contains(&run_ms) {
                continue;
            }
            let old = match max_age {
                None => true,
                Some(age) => now_ms.saturating_sub(run_ms) > age.as_millis() as u64,
            };
            if old && e.path().is_dir() && std::fs::remove_dir_all(e.path()).is_ok() {
                removed += 1;
            }
        }
        if root.file_name().map(|n| n != TRASH_DIR).unwrap_or(false) {
            // a legacy in-app trash: gone once empty
            let _ = std::fs::remove_dir(root);
        }
    }
    removed
}

fn plan_inner(
    rule: &SortRule,
    listing: &[ListedFile],
    dest_view: &dyn DestView,
    now: SystemTime,
    trash: Option<&[String]>,
) -> Result<Plan, MatchError> {
    // W5: an invalid rule must not reach a plan (and therefore not run).
    let errors = validate(rule);
    if !errors.is_empty() {
        return Err(MatchError(
            errors
                .iter()
                .map(|e| e.0.clone())
                .collect::<Vec<_>>()
                .join("; "),
        ));
    }
    let cm = compile(&rule.matcher)?;
    let mut out = Plan::default();
    let mut sorted: Vec<&ListedFile> = listing.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut reserved: HashSet<PathBuf> = HashSet::new();
    let (dest, policy) = match &rule.action {
        Action::Move { dest } | Action::Copy { dest } => (Some(dest), rule.conflict),
        Action::Delete => (None, rule.conflict),
    };
    if let Some(d) = dest {
        out.dest_roots.push(d.root.clone());
    }
    let trash = if dest.is_none() { trash } else { None };
    if let Some(ts) = trash {
        // Every source's trash run folder is a destination root, so the
        // journal names them all (undo, usage, Empty trash, expiry, prune).
        for t in ts {
            if !out.dest_roots.contains(t) {
                out.dest_roots.push(t.clone());
            }
        }
        out.trash = ts.first().cloned();
    }
    let mut created: HashSet<String> = HashSet::new();
    for f in sorted {
        // W6: hidden is decided by the matcher (include_hidden), not here.
        let facts = FileFacts {
            name: f
                .path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string(),
            rel_path: f.rel_path.clone(),
            size: f.size,
            mtime: f.mtime,
            hidden_path: f.hidden,
        };
        match matches(&cm, &facts, now) {
            MatchVerdict::Match => {}
            MatchVerdict::Reject(r) => {
                out.rejected.push((f.path.clone(), r));
                continue;
            }
        }
        if let (None, Some(ts)) = (dest, trash) {
            // Delete into the trash of the file's own source (its volume): a
            // move under trash/<source name>/<rel>, never over anything there.
            let si = source_index_of(rule, &f.path);
            let t = ts.get(si).or(ts.first()).map(String::as_str).unwrap_or_default();
            let src_root = source_root_of(rule, &f.path);
            let src_name = src_root.trim_end_matches('/').rsplit('/').next().unwrap_or("source");
            let mut wanted = PathBuf::from(t);
            let mut segs: Vec<&str> = vec![if src_name.is_empty() { "source" } else { src_name }];
            let rel_dirs: Vec<&str> = f.rel_path.split('/').collect();
            segs.extend(rel_dirs[..rel_dirs.len().saturating_sub(1)].iter().copied());
            for s in segs {
                wanted.push(s);
                let dir = wanted.to_string_lossy().into_owned();
                if created.insert(dir.clone()) && !dest_view.exists(&wanted) {
                    out.created_dirs.push(dir);
                }
            }
            wanted.push(&facts.name);
            let outcome = resolve_conflict(
                ConflictPolicy::RenameSuffix,
                &wanted,
                |p| dest_view.exists(p),
                &reserved,
            );
            let dst_path = match &outcome {
                ConflictOutcome::Proceed(p) => {
                    reserved.insert(fold_path(p));
                    p.clone()
                }
                ConflictOutcome::Overwrite(p) | ConflictOutcome::Skip(p) => p.clone(),
            };
            out.items.push(PlanItem {
                src: f.path.clone(),
                dst: dst_path.to_string_lossy().into_owned(),
                size: f.size,
                mtime_ns: f.mtime_ns,
                key: f.key,
                conflict: outcome,
            });
            continue;
        }
        let Some(d) = dest else {
            // W1: a DELETE is a real item (the engine removes it); it is
            // never planned as Skip.
            out.items.push(PlanItem {
                src: f.path.clone(),
                dst: String::new(),
                size: f.size,
                mtime_ns: f.mtime_ns,
                key: f.key,
                conflict: ConflictOutcome::Proceed(PathBuf::new()),
            });
            continue;
        };
        // W11: {source} is the source root this file actually came from.
        let src_root = source_root_of(rule, &f.path);
        // Date folders follow the phone's local time at the file's own
        // mtime (DST-aware), not UTC.
        let tz = local_offset_at(f.mtime);
        let segments = match render_dest(d, &facts, &src_root, &tz) {
            Ok(s) => s,
            Err(e) => {
                out.warnings.push(format!("{}: {e}", f.path));
                continue;
            }
        };
        let mut wanted = PathBuf::from(&d.root);
        for s in &segments {
            wanted.push(s);
            let dir = wanted.to_string_lossy().into_owned();
            if dir != d.root && created.insert(dir.clone()) && !dest_view.exists(&wanted) {
                out.created_dirs.push(dir);
            }
        }
        wanted.push(&facts.name);
        let outcome = resolve_conflict(policy, &wanted, |p| dest_view.exists(p), &reserved);
        let dst_path = match &outcome {
            ConflictOutcome::Proceed(p) => {
                reserved.insert(fold_path(p));
                p.clone()
            }
            ConflictOutcome::Overwrite(p) => p.clone(),
            ConflictOutcome::Skip(p) => p.clone(),
        };
        out.items.push(PlanItem {
            src: f.path.clone(),
            dst: dst_path.to_string_lossy().into_owned(),
            size: f.size,
            mtime_ns: f.mtime_ns,
            key: f.key,
            conflict: outcome,
        });
    }
    out.created_dirs.sort();
    Ok(out)
}

/// The source root a listed file came from (the longest matching one).
fn source_root_of(rule: &SortRule, path: &str) -> String {
    rule.sources.get(source_index_of(rule, path)).map(|s| s.path.clone()).unwrap_or_default()
}

/// The index of the source a listed file came from (the longest matching
/// one; the first when none matches).
fn source_index_of(rule: &SortRule, path: &str) -> usize {
    rule.sources
        .iter()
        .enumerate()
        .filter(|(_, s)| path.starts_with(&format!("{}/", s.path.trim_end_matches('/'))))
        .max_by_key(|(_, s)| s.path.len())
        .map(|(i, _)| i)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Validation and safety (7.1 / 7.7)

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError(pub String);

/// Canonical comparison form: `/sdcard` and `/storage/self/primary` are the
/// same tree as `/storage/emulated/0`, `//` and `.` disappear, and a trailing
/// slash is irrelevant.  `..` is preserved so validation can reject it.
fn normalize_rule_path(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    for alias in ["/sdcard", "/storage/self/primary"] {
        if s == alias {
            s = "/storage/emulated/0".into();
        } else if let Some(rest) = s.strip_prefix(&format!("{alias}/")) {
            s = format!("/storage/emulated/0/{rest}");
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// A folder for comparing sources: its canonical path (symlinks resolved, or
/// the normalised spelling when it cannot be resolved, e.g. not there yet) and
/// its (device, inode) when it exists.
struct CanonFolder {
    path: String,
    id: Option<(u64, u64)>,
}

fn canon_folder(p: &str) -> CanonFolder {
    use std::os::unix::fs::MetadataExt;
    let norm = normalize_rule_path(p);
    if has_dotdot(&norm) {
        return CanonFolder { path: norm, id: None };
    }
    let path = std::fs::canonicalize(p.trim())
        .ok()
        .and_then(|c| c.to_str().map(normalize_rule_path))
        .unwrap_or_else(|| norm.clone());
    let id = std::fs::metadata(p.trim()).ok().map(|m| (m.dev(), m.ino()));
    CanonFolder { path, id }
}

/// Same folder: same (device, inode) when both exist, else the same
/// canonical / normalised path.
fn same_folder(a: &CanonFolder, b: &CanonFolder) -> bool {
    match (a.id, b.id) {
        (Some(x), Some(y)) => x == y,
        _ => a.path == b.path,
    }
}

fn is_under(child: &str, parent: &str) -> bool {
    child == parent || child.starts_with(&format!("{}/", parent.trim_end_matches('/')))
}

fn has_dotdot(path: &str) -> bool {
    path.split('/').any(|c| c == "..")
}

fn under_android_private(path: &str) -> bool {
    let comps: Vec<&str> = path.split('/').collect();
    comps
        .windows(2)
        .any(|w| w == ["Android", "data"] || w == ["Android", "obb"])
}

pub fn validate(rule: &SortRule) -> Vec<RuleError> {
    let mut errors = Vec::new();
    if rule.name.trim().is_empty() {
        errors.push(RuleError("name is required".into()));
    }
    if rule.sources.is_empty() {
        errors.push(RuleError("at least one source is required".into()));
    }
    let norm_sources: Vec<String> = rule
        .sources
        .iter()
        .map(|s| normalize_rule_path(&s.path))
        .collect();
    let canon_sources: Vec<CanonFolder> = rule.sources.iter().map(|s| canon_folder(&s.path)).collect();
    for (i, s) in rule.sources.iter().enumerate() {
        if has_dotdot(&s.path) {
            errors.push(RuleError(format!("source contains ..: {}", s.path)));
        }
        let sroot = &norm_sources[i];
        if sroot == "/" {
            errors.push(RuleError("source is the filesystem root".into()));
        }
        if under_android_private(sroot) {
            errors.push(RuleError(format!(
                "source is under Android/data or Android/obb: {}",
                s.path
            )));
        }
        // The same folder twice (any spelling: `/sdcard` alias, symlink,
        // trailing slash) lists every file twice.  Reported once, on the
        // later one.
        if (0..i).any(|j| same_folder(&canon_sources[j], &canon_sources[i])) {
            errors.push(RuleError(format!("source is listed twice: {}", s.path)));
        }
        if rule.sources.iter().enumerate().any(|(j, o)| {
            j != i
                && o.recursive
                && !same_folder(&canon_sources[j], &canon_sources[i])
                && (is_under(sroot, &norm_sources[j])
                    || is_under(&canon_sources[i].path, &canon_sources[j].path))
        }) {
            errors.push(RuleError(format!(
                "source is redundant under a recursive source: {}",
                s.path
            )));
        }
    }
    if let Action::Move { dest } | Action::Copy { dest } = &rule.action {
        if has_dotdot(&dest.root) {
            errors.push(RuleError("destination contains ..".into()));
        }
        let droot = normalize_rule_path(&dest.root);
        if dest.root.contains('\\') || dest.root.contains("/./") {
            errors.push(RuleError("destination is not a normalised path".into()));
        }
        if norm_sources.contains(&droot) {
            errors.push(RuleError("source equals destination".into()));
        }
        for (i, s) in rule.sources.iter().enumerate() {
            let sroot = &norm_sources[i];
            if s.recursive && is_under(&droot, sroot) {
                errors.push(RuleError(format!(
                    "destination is inside the recursive source {}",
                    s.path
                )));
            }
            if is_under(sroot, &droot) {
                errors.push(RuleError(format!(
                    "source {} is inside the destination",
                    s.path
                )));
            }
        }
        let comps: Vec<&str> = droot.split('/').collect();
        if comps.windows(2).any(|w| w == ["Android", "data"] || w == ["Android", "obb"]) {
            errors.push(RuleError("destination is under Android/data or Android/obb".into()));
        }
        if !dest.template.is_empty() && dest.template.split('/').any(|s| s == "..") {
            errors.push(RuleError("template contains ..".into()));
        }
    }
    if let Some(max) = rule.matcher.max_size {
        if let Some(min) = rule.matcher.min_size {
            if min > max {
                errors.push(RuleError("min size > max size".into()));
            }
        }
    }
    if let Some(max) = rule.matcher.max_age_days {
        if let Some(min) = rule.matcher.min_age_days {
            if min > max {
                errors.push(RuleError("min age > max age".into()));
            }
        }
    }
    if let Err(e) = compile(&rule.matcher) {
        errors.push(RuleError(format!("pattern: {e}")));
    }
    match &rule.triggers.schedule {
        Some(Schedule::EveryHours { hours }) if !(1..=SCHEDULE_MAX_HOURS).contains(hours) => {
            errors.push(RuleError(format!("schedule: every 1 to {SCHEDULE_MAX_HOURS} hours")));
        }
        Some(Schedule::Daily { minute } | Schedule::Weekly { minute, .. }) if *minute >= 1440 => {
            errors.push(RuleError("schedule: the time is not a time of day".into()));
        }
        Some(Schedule::Weekly { days, .. }) if days.is_empty() || days.iter().any(|d| !(1..=7).contains(d)) => {
            errors.push(RuleError("schedule: pick weekdays (1 = Monday … 7 = Sunday)".into()));
        }
        _ => {}
    }
    errors
}

// ---------------------------------------------------------------------------
// Execution (7.3)

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunHeader {
    pub run_id: u64,
    pub rule_id: RuleId,
    pub rule_name: String,
    pub dest_roots: Vec<String>,
    pub created_dirs: Vec<String>,
}

/// Runs a plan as one job (see [`execute_keep`]); a file a Replace rule
/// replaces is kept in the destination volume's trash ([`volume_trash`]).
pub fn execute(
    engine: &JobEngine,
    rule: &SortRule,
    p: &Plan,
    journal: &Path,
    run_id: u64,
) -> Result<u64, FsError> {
    execute_keep(engine, rule, p, journal, run_id, None)
}

/// The trash root that keeps the files a Replace run replaces: the
/// destination volume's `.blazer-trash` (found from the nearest existing
/// folder of the destination when it is not there yet).
fn keep_root_for(dest_root: &str) -> Option<PathBuf> {
    let mut cur = PathBuf::from(dest_root.trim_end_matches('/'));
    loop {
        if let Some(t) = volume_trash(&cur.to_string_lossy()) {
            return Some(t);
        }
        if !cur.pop() || cur.as_os_str().is_empty() || cur == Path::new("/") {
            return None;
        }
    }
}

/// A free name for `name` in `dir` (`name`, `name (1)`, …).
fn free_in(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = split_suffix(name);
    let mut n = 1u32;
    loop {
        let c = dir.join(format!("{stem} ({n}){ext}"));
        if std::fs::symlink_metadata(&c).is_err() || n == u32::MAX {
            return c;
        }
        n += 1;
    }
}

/// Runs a plan as ONE job of the engine, journalled item by item.
///
/// The journal records what the run DID, not what the plan said: a
/// destination is `replaced` only when a file really stood there when this
/// item ran.  Such a file is never destroyed: right before the item runs it
/// is renamed into `<keep root>/<run id>/` (the destination volume's
/// `.blazer-trash` unless `keep_root` is given), and the journal names where
/// it went (`kept`), so undo puts it back.  A run never does more than its
/// plan showed: an item planned as a plain move/copy whose destination name
/// is taken by the time it runs is skipped under the Replace policy (the
/// preview did not show a replace), and a planned replace with no trash to
/// keep the old file in is skipped too.
pub fn execute_keep(
    engine: &JobEngine,
    rule: &SortRule,
    p: &Plan,
    journal: &Path,
    run_id: u64,
    keep_root: Option<&Path>,
) -> Result<u64, FsError> {
    execute_with(engine, rule, p, journal, run_id, keep_root)
}

/// The `error` of a Done line the interim gate of round 4 (removed by G1,
/// 2026-12-16) wrote for an unattended replace it held back; still counted
/// as `held` when an older journal is read.
pub const HELD_FOR_ENGINE_FIX: &str =
    "not replaced: an unattended run replaces only by a same-volume move until the engine fix (Copy and cross-volume replaces wait)";

fn execute_with(
    engine: &JobEngine,
    rule: &SortRule,
    p: &Plan,
    journal: &Path,
    run_id: u64,
    keep_root: Option<&Path>,
) -> Result<u64, FsError> {
    // W5: never execute an invalid rule, even if the caller skipped plan().
    let errors = validate(rule);
    if !errors.is_empty() {
        return Err(FsError::invalid_name(&errors[0].0));
    }
    // A shut-down engine (the app's context was freed) runs nothing: no
    // journal run is started that could only fail as "Disconnected".
    if engine.is_shut_down() {
        return Err(FsError::with_message(fs_types::FsErrorKind::Disconnected, "the job engine is shut down"));
    }
    // M1: a file an earlier, interrupted run kept aside (crash, kill) goes
    // back to its name before this run touches anything.
    if journal.exists() {
        let _ = recover_kept(journal);
    }
    // S2: ONE active run per rule, whoever asks (arrival burst, catch-up,
    // schedule, Preview -> Run, the main button): every run goes through
    // here, and the slot is held from this check until the job is submitted
    // and recorded.  A second request while the rule's job runs is refused
    // with `Busy` (the callers re-queue background requests once).
    let mut slots = rule_slots().lock().unwrap_or_else(|e| e.into_inner());
    let slot_key = (journal.to_path_buf(), rule.id);
    if let Some(&job) = slots.get(&slot_key) {
        if matches!(engine.state(job), Some(s) if !job_finished(s)) {
            return Err(FsError::with_message(
                fs_types::FsErrorKind::Busy,
                format!("“{}” is already running; try again when it has finished", rule.name),
            ));
        }
    }
    let keep_run: Option<PathBuf> = match (&rule.action, rule.conflict) {
        (Action::Move { dest } | Action::Copy { dest }, ConflictPolicy::Overwrite)
            if p.items.iter().any(|i| matches!(i.conflict, ConflictOutcome::Overwrite(_))) =>
        {
            keep_root
                .map(Path::to_path_buf)
                .or_else(|| keep_root_for(&dest.root))
                .map(|r| r.join(run_id.to_string()))
        }
        _ => None,
    };
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(journal)
        .map_err(|e| FsError::from_io(&e, None))?;
    let writer = Arc::new(JournalWriter {
        file: Mutex::new(file),
        line_lock: journal_lock(journal),
        path: journal.to_path_buf(),
    });
    // NEW-2: a torn last line from a full disk must not be glued to the next
    // run's Start line.
    ensure_newline(&writer)?;
    let mut dest_roots = p.dest_roots.clone();
    if let Some(k) = &keep_run {
        // Named like a trash run folder (`…/<run id>`): prune keeps the run
        // while it exists, and usage / Empty trash / expiry find it.
        dest_roots.push(k.to_string_lossy().into_owned());
    }
    let header = RunHeader {
        run_id,
        rule_id: rule.id,
        rule_name: rule.name.clone(),
        dest_roots,
        created_dirs: Vec::new(),
    };
    write_line(&writer, &JournalLine::Start(header))?;
    let to_trash = matches!(rule.action, Action::Delete) && p.trash.is_some();
    let (op, conflict) = match &rule.action {
        Action::Move { .. } => (RunOp::Move, rule.conflict),
        Action::Copy { .. } => (RunOp::Copy, rule.conflict),
        // Into the trash: a move that never replaces anything there.
        Action::Delete if to_trash => (RunOp::Move, ConflictPolicy::RenameSuffix),
        Action::Delete => (RunOp::Delete, rule.conflict),
    };
    let mut items = Vec::new();
    for item in p.items.iter() {
        let dst = match item.conflict {
            ConflictOutcome::Proceed(ref path) | ConflictOutcome::Overwrite(ref path) => {
                path.clone()
            }
            ConflictOutcome::Skip(_) => continue,
        };
        let src = local_location(&item.src)?;
        let dst_loc = if op == RunOp::Delete {
            Location::new(RootSpec::Local, BPath::root())
        } else {
            local_location(&dst.to_string_lossy())?
        };
        let planned_replace = matches!(item.conflict, ConflictOutcome::Overwrite(_));
        items.push(RunItem {
            src,
            dst: dst_loc,
            op,
            expected: Some(ExpectedFile {
                size: item.size,
                mtime_ns: item.mtime_ns,
                key: item.key,
            }),
            conflict: match conflict {
                // Replace only what the plan showed as a replace, and only
                // with somewhere to keep the old file; any other taken name
                // is left alone (the item is skipped).  M2: the old file is
                // kept aside at Intent (below) and the engine publishes the
                // new one NO-REPLACE: a file that arrives at the name in
                // between is never replaced (the item fails, the kept file
                // stays in the trash, journalled).
                ConflictPolicy::Overwrite if planned_replace && keep_run.is_some() => SortConflict::ReplaceKeptAside,
                ConflictPolicy::Overwrite => SortConflict::Skip,
                ConflictPolicy::RenameSuffix => SortConflict::RenameSuffix,
                ConflictPolicy::SkipIfIdentical => SortConflict::SkipIfIdentical,
                ConflictPolicy::Skip => SortConflict::Skip,
            },
        });
    }
    // src -> (where the replaced file went, its size and (dev, ino)), filled
    // at each item's intent and read back for its done line.
    let kept_at: Arc<Mutex<HashMap<String, Kept>>> = Arc::new(Mutex::new(HashMap::new()));
    let keep_root_dir: Option<PathBuf> = keep_run.as_ref().and_then(|k| k.parent().map(Path::to_path_buf));
    let writer2 = Arc::clone(&writer);
    let kept_left = keep_run.as_ref().map(|_| (Arc::clone(&kept_at), Arc::clone(&writer)));
    let op_name = match op {
        RunOp::Move if to_trash => "trash",
        RunOp::Move => "move",
        RunOp::Copy => "copy",
        RunOp::Delete => "delete",
    };
    let sink = RunSink(Arc::new(move |ev| {
        match ev {
            RunEvent::Intent(item) => {
                let src = item.src.path.display_lossy();
                let dst = if item.op == RunOp::Delete {
                    None
                } else {
                    Some(item.dst.path.display_lossy())
                };
                // What stands at the destination NOW decides: the engine
                // replaces only under Overwrite, and only then is anything
                // moved aside (journalled first, then renamed).
                let standing = match (&dst, item.conflict) {
                    (Some(d), SortConflict::ReplaceKeptAside) => std::fs::symlink_metadata(d).ok().map(|m| (d.clone(), m)),
                    _ => None,
                };
                let kept = match (standing, &keep_run, &keep_root_dir) {
                    (Some((d, m)), Some(run_dir), Some(root)) => {
                        use std::os::unix::fs::MetadataExt;
                        prepare_trash(root)?;
                        std::fs::create_dir_all(run_dir).map_err(|e| FsError::from_io(&e, None))?;
                        let name = Path::new(&d).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "replaced".into());
                        let to = free_in(run_dir, &name);
                        let k = Kept {
                            path: to.to_string_lossy().into_owned(),
                            size: m.len(),
                            key: Some((m.dev(), m.ino())),
                            dst: d.clone(),
                        };
                        write_line(
                            &writer2,
                            &JournalLine::Intent {
                                run_id,
                                op: op_name.to_string(),
                                src: src.clone(),
                                dst: dst.clone(),
                                replaced: true,
                                kept: Some(k.path.clone()),
                                kept_size: Some(k.size),
                                kept_key: k.key,
                            },
                        )?;
                        // Recorded BEFORE the rename: whatever ends this
                        // item from here on (failure, cancel, a panic, the
                        // job's end) finds the kept file and puts it back
                        // unless the item completed.
                        kept_at.lock().unwrap_or_else(|e| e.into_inner()).insert(src.clone(), k.clone());
                        // A failed rename fails the run: the old file is
                        // never replaced without a copy kept.
                        if let Err(e) = std::fs::rename(&d, &to) {
                            kept_at.lock().unwrap_or_else(|e| e.into_inner()).remove(&src);
                            // Nothing was moved: the intent's `kept` must not
                            // make undo report a lost file that never existed.
                            write_line(
                                &writer2,
                                &JournalLine::KeptBack {
                                    run_id,
                                    src: src.clone(),
                                    kept: k.path.clone(),
                                    dst: d.clone(),
                                    state: KEPT_NOT_MOVED.into(),
                                    why: Some(e.to_string()),
                                },
                            )?;
                            return Err(FsError::from_io(&e, None));
                        }
                        Some(k)
                    }
                    (Some(_), _, _) => {
                        return Err(FsError::with_message(
                            fs_types::FsErrorKind::NotSupported,
                            "no trash to keep the replaced file in",
                        ));
                    }
                    _ => None,
                };
                match kept {
                    Some(_) => {}
                    None => write_line(
                        &writer2,
                        &JournalLine::Intent {
                            run_id,
                            op: op_name.to_string(),
                            src,
                            dst,
                            replaced: false,
                            kept: None,
                            kept_size: None,
                            kept_key: None,
                        },
                    )?,
                }
            }
            RunEvent::Done(r) => {
                let meta = if r.outcome == RunOutcome::Done {
                    r.dst.as_ref().and_then(|d| meta_of(&d.path))
                } else {
                    None
                };
                let src = r.src.path.display_lossy();
                let kept = kept_at.lock().unwrap_or_else(|e| e.into_inner()).remove(&src);
                let completed = r.outcome == RunOutcome::Done;
                write_line(
                    &writer2,
                    &JournalLine::Done {
                        run_id,
                        op: op_name.to_string(),
                        kept: kept.as_ref().map(|k| k.path.clone()),
                        src: src.clone(),
                        dst: r.dst.as_ref().map(|d| d.path.display_lossy()),
                        outcome: match r.outcome {
                            RunOutcome::Done => "done",
                            RunOutcome::Skipped => "skipped",
                            RunOutcome::Failed => "failed",
                            // Counted with the failed items in history; the
                            // source is still there, the destination holds
                            // the run's complete file.
                            RunOutcome::CopiedSourceKept => OUTCOME_COPIED_SOURCE_KEPT,
                        }
                        .to_string(),
                        error: r.error,
                        size: meta.map(|m| m.0),
                        mtime_ns: meta.and_then(|m| m.1),
                        key: meta.and_then(|m| m.2),
                    },
                )?;
                // M1: the item did not complete — the file it would have
                // replaced goes straight back to its name (never over
                // anything), else it would sit in the trash until expiry.
                // S1: a move whose copy was published but whose source was
                // kept DID replace the name: the kept file is the replaced
                // one (normal expiry), never "put back" over the run's file.
                if let (Some(k), RunOutcome::CopiedSourceKept) = (&kept, r.outcome) {
                    write_line(
                        &writer2,
                        &JournalLine::KeptBack {
                            run_id,
                            src: src.clone(),
                            kept: k.path.clone(),
                            dst: k.dst.clone(),
                            state: KEPT_REPLACED.into(),
                            why: None,
                        },
                    )?;
                } else if let (Some(k), false) = (kept, completed) {
                    put_back(&writer2, run_id, &src, &k)?;
                }
            }
            RunEvent::CreatedDir { path, key } => {
                write_line(
                    &writer2,
                    &JournalLine::Dir {
                        run_id,
                        path: path.display_lossy(),
                        key: key.map(|k| (k.a, k.b)),
                    },
                )?;
            }
        }
        Ok(())
    }));
    if kept_left.is_some() {
        active_keep().lock().unwrap_or_else(|e| e.into_inner()).insert((journal.to_path_buf(), run_id));
    }
    let job = engine.submit(JobSpec::RunPlan {
        items,
        sink: Some(sink),
    });
    slots.insert(slot_key, job);
    drop(slots);
    if let Some((kept_at, writer)) = kept_left {
        // The job's end (done, failed, cancelled — a panic in the engine
        // ends it as failed): every file still kept aside belongs to an
        // item that never completed and goes back to its name.
        let eng = engine.clone();
        let guard = ActiveKeep(journal.to_path_buf(), run_id);
        let spawned = std::thread::Builder::new().name("blazer-sort-keep".into()).spawn(move || {
            let _guard = guard;
            while matches!(eng.state(job), Some(s) if !job_finished(s)) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let left: Vec<(String, Kept)> = kept_at.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
            for (src, k) in left {
                let _ = put_back(&writer, run_id, &src, &k);
            }
        });
        if spawned.is_err() {
            // no watcher thread: the next run / service start recovers it
            active_keep().lock().unwrap_or_else(|e| e.into_inner()).remove(&(journal.to_path_buf(), run_id));
        }
    }
    Ok(job)
}

/// The job of each rule's latest run, per journal (S2: [`execute_keep`]).
fn rule_slots() -> &'static Mutex<HashMap<(PathBuf, RuleId), u64>> {
    static S: std::sync::OnceLock<Mutex<HashMap<(PathBuf, RuleId), u64>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The job of `rule_id`'s run on `journal` while it is still going (S2).
pub fn active_run(engine: &JobEngine, journal: &Path, rule_id: RuleId) -> Option<u64> {
    let job = *rule_slots().lock().unwrap_or_else(|e| e.into_inner()).get(&(journal.to_path_buf(), rule_id))?;
    matches!(engine.state(job), Some(s) if !job_finished(s)).then_some(job)
}

/// True for the error [`execute`] returns while the rule's run is going.
pub fn is_busy(e: &FsError) -> bool {
    matches!(e.kind, fs_types::FsErrorKind::Busy)
}

/// Runs of this process that may still have files kept aside
/// (`(journal, run id)`): [`recover_kept`] leaves them to their own run.
fn active_keep() -> &'static Mutex<HashSet<(PathBuf, u64)>> {
    static A: std::sync::OnceLock<Mutex<HashSet<(PathBuf, u64)>>> = std::sync::OnceLock::new();
    A.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Takes a run out of [`active_keep`] when dropped (also when its thread
/// unwinds from a panic).
struct ActiveKeep(PathBuf, u64);

impl Drop for ActiveKeep {
    fn drop(&mut self) {
        active_keep().lock().unwrap_or_else(|e| e.into_inner()).remove(&(self.0.clone(), self.1));
    }
}

/// `Done.outcome` of a move whose copy is complete at `dst` while its source
/// was kept (fs-backend S1): counted with the failed items.
pub const OUTCOME_COPIED_SOURCE_KEPT: &str = "copied-source-kept";

/// `KeptBack.state`: the kept file is back under its name.
pub const KEPT_RESTORED: &str = "restored";
/// `KeptBack.state`: it stays in the trash (`why`: "name taken", an error);
/// counted in the run's summary and listed in History with Restore / Delete
/// ([`kept_files`]); the trash expiry removes it after [`KEPT_LEFT_MAX_AGE`].
pub const KEPT_LEFT: &str = "left";
/// `KeptBack.state`: the keep-aside rename itself failed; nothing was kept.
pub const KEPT_NOT_MOVED: &str = "not-moved";
/// `KeptBack.state`: an interrupted move or copy had in fact completed; the
/// kept file is the replaced one (undo puts it back).
pub const KEPT_REPLACED: &str = "replaced";
/// `KeptBack.state`: a left file the user deleted from History.
pub const KEPT_DELETED: &str = "deleted";

/// Renames `from` to `to` only while `to` is free.  ONE implementation:
/// fs-local's no-replace rename (renameat2 NOREPLACE -> link + unlink with
/// a (dev, ino)-checked rollback -> check + rename; see `LocalBackend::rename`
/// for which errno falls through where).  A taken name is `Exists`.
fn rename_noreplace(from: &Path, to: &Path) -> Result<(), FsError> {
    use std::os::unix::ffi::OsStrExt;
    let f = BPath::parse(from.as_os_str().as_bytes())?;
    let t = BPath::parse(to.as_os_str().as_bytes())?;
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    fs_local::LocalBackend::new().rename(&f, &t, fs_backend::RenameFlags { no_replace: true }, &cx)
}

/// M1: puts a file kept aside for an item that did not complete back under
/// its name — only the very file kept, never over anything — and journals
/// what became of it ([`JournalLine::KeptBack`]).  Returns the state
/// written ("" when there was nothing to say: nothing was ever kept).
fn put_back(writer: &JournalWriter, run_id: u64, src: &str, k: &Kept) -> Result<&'static str, FsError> {
    use std::os::unix::fs::MetadataExt;
    let (state, why): (&'static str, Option<String>) = match std::fs::symlink_metadata(&k.path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match std::fs::symlink_metadata(&k.dst) {
            // already back (a crash after the rename back, before its line)
            Ok(m) if k.key == Some((m.dev(), m.ino())) => (KEPT_RESTORED, None),
            _ => return Ok(""),
        },
        Err(e) => (KEPT_LEFT, Some(format!("cannot look at it: {e}"))),
        Ok(m) if k.key.is_some_and(|key| key != (m.dev(), m.ino())) => {
            (KEPT_LEFT, Some("another file has its place in the trash".into()))
        }
        Ok(_) => match rename_noreplace(Path::new(&k.path), Path::new(&k.dst)) {
            Ok(()) => (KEPT_RESTORED, None),
            Err(e) if e.is_exists() => (KEPT_LEFT, Some("name taken".into())),
            Err(e) => (KEPT_LEFT, Some(e.to_string())),
        },
    };
    write_line(
        writer,
        &JournalLine::KeptBack {
            run_id,
            src: src.to_string(),
            kept: k.path.clone(),
            dst: k.dst.clone(),
            state: state.into(),
            why,
        },
    )?;
    Ok(state)
}

/// What [`recover_kept`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Recovered {
    /// Kept files put back under their name.
    pub restored: usize,
    /// Kept files left in the trash (name taken, an error).
    pub left: usize,
}

/// M1, at a run's start and at service start: every file a run of `journal`
/// kept aside for an item that never completed (the process died between
/// the keep-aside and the move, or before the item's done line) goes back
/// to its name ([`put_back`]).  Runs still going in this process are left to
/// their own run.  An interrupted move or copy that did complete ([`replace_finished`]:
/// a different file at the name) is journalled as [`KEPT_REPLACED`].
pub fn recover_kept(journal: &Path) -> Result<Recovered, FsError> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let text = match std::fs::read_to_string(journal) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Recovered::default()),
        Err(e) => return Err(FsError::from_io(&e, None)),
    };
    let st = kept_states(&text);
    let active: HashSet<u64> = active_keep()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(j, _)| j == journal)
        .map(|(_, id)| *id)
        .collect();
    let mut out = Recovered::default();
    let todo: Vec<_> = st
        .kept
        .iter()
        .filter(|(key, _)| !active.contains(&key.0) && !st.back.contains_key(*key))
        .filter(|(key, _)| st.done.get(*key).map(String::as_str) != Some("done"))
        .collect();
    if todo.is_empty() {
        return Ok(out);
    }
    let writer = open_writer(journal)?;
    for ((run_id, src), (op, k)) in todo {
        if replace_finished(&st, *run_id, src, op, k) {
            write_line(
                &writer,
                &JournalLine::KeptBack {
                    run_id: *run_id,
                    src: src.clone(),
                    kept: k.path.clone(),
                    dst: k.dst.clone(),
                    state: KEPT_REPLACED.into(),
                    why: None,
                },
            )?;
            continue;
        }
        match put_back(&writer, *run_id, src, k)? {
            KEPT_RESTORED => out.restored += 1,
            KEPT_LEFT => out.left += 1,
            _ => {}
        }
    }
    Ok(out)
}

/// True when an interrupted item whose old destination file was kept aside
/// had in fact REPLACED it (the process died after the publish, before the
/// item's done line): a different file than the kept one stands at the
/// name, the kept file is still there, and
/// - the journal shows the publish (a done line saying the copy is complete
///   with the source kept), or
/// - a move: its source is gone (moved), or
/// - a copy: its source still exists and the file at the name has the
///   source's size and mtime (the copy keeps the mtime).
///
/// Then the kept file is the replaced one (journalled "replaced", normal
/// trash expiry, undo puts it back); putting it "back" would fail on the
/// taken name and leave it "left" forever.
fn replace_finished(st: &KeptStates, run_id: u64, src: &str, op: &str, k: &Kept) -> bool {
    use std::os::unix::fs::MetadataExt;
    let key = (run_id, src.to_string());
    let journal_publish = match st.done.get(&key).map(String::as_str) {
        None => false,
        Some(OUTCOME_COPIED_SOURCE_KEPT) => true,
        // any other done line: the item ended without completing
        Some(_) => return false,
    };
    let Ok(at_dst) = std::fs::symlink_metadata(&k.dst) else { return false };
    let other_at_dst = k.key != Some((at_dst.dev(), at_dst.ino()));
    if !other_at_dst || std::fs::symlink_metadata(&k.path).is_err() {
        return false;
    }
    if journal_publish {
        return true;
    }
    let src_now = std::fs::symlink_metadata(src);
    match op {
        "move" => src_now.is_err(),
        "copy" => src_now.is_ok_and(|s| {
            s.is_file()
                && s.len() == at_dst.len()
                && (s.mtime(), s.mtime_nsec()) == (at_dst.mtime(), at_dst.mtime_nsec())
        }),
        _ => false,
    }
}

/// The kept-aside bookkeeping of a journal: per `(run id, src)` the kept
/// file (from the item's last intent), the item's outcome, and the last
/// `KeptBack` state.
struct KeptStates {
    kept: HashMap<(u64, String), (String, Kept)>,
    done: HashMap<(u64, String), String>,
    back: HashMap<(u64, String), String>,
}

fn kept_states(text: &str) -> KeptStates {
    let mut st = KeptStates { kept: HashMap::new(), done: HashMap::new(), back: HashMap::new() };
    for line in text.lines() {
        match serde_json::from_str::<JournalLine>(line) {
            Ok(JournalLine::Intent { run_id, op, src, dst: Some(dst), kept: Some(kept), kept_size, kept_key, .. }) => {
                st.kept.insert(
                    (run_id, src),
                    (op, Kept { path: kept, size: kept_size.unwrap_or(0), key: kept_key, dst }),
                );
            }
            Ok(JournalLine::Done { run_id, src, outcome, .. }) => {
                st.done.insert((run_id, src), outcome);
            }
            Ok(JournalLine::KeptBack { run_id, src, state, .. }) => {
                st.back.insert((run_id, src), state);
            }
            _ => {}
        }
    }
    st
}

/// Run ids whose trash folder holds a file kept aside for an item that did
/// not complete and that is not back under its name: the only copy of that
/// file.  The trash expiry never removes such a run folder.
pub fn runs_holding_kept(journal: &Path) -> HashSet<u64> {
    let Ok(text) = std::fs::read_to_string(journal) else { return HashSet::new() };
    let st = kept_states(&text);
    let mut out: HashSet<u64> = active_keep()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(j, _)| j == journal)
        .map(|(_, id)| *id)
        .collect();
    for (key, (_, k)) in &st.kept {
        if st.done.get(key).map(String::as_str) == Some("done") {
            continue;
        }
        if matches!(
            st.back.get(key).map(String::as_str),
            Some(KEPT_RESTORED | KEPT_NOT_MOVED | KEPT_REPLACED | KEPT_DELETED)
        ) {
            continue;
        }
        if std::fs::symlink_metadata(&k.path).is_ok() {
            out.insert(key.0);
        }
    }
    out
}

/// The trash expiry for a journal's trash ([`expire_trash`] over
/// [`trash_roots_from_journal`]): first puts interrupted runs' kept files
/// back ([`recover_kept`]), then keeps a run folder that still holds a kept
/// file of an item that did not complete ([`runs_holding_kept`], listed in
/// History with Restore / Delete, [`kept_files`]) for
/// [`KEPT_LEFT_MAX_AGE`] instead of `max_age`; after that it expires too.
pub fn expire_journal_trash(journal: &Path, now: SystemTime, max_age: Duration) -> usize {
    let _ = recover_kept(journal);
    let roots = trash_roots_from_journal(journal);
    let now_ms = now.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let left_ms = KEPT_LEFT_MAX_AGE.as_millis() as u64;
    let keep: HashSet<u64> =
        runs_holding_kept(journal).into_iter().filter(|run_ms| now_ms.saturating_sub(*run_ms) <= left_ms).collect();
    expire_trash_except(&roots, now, Some(max_age), &keep)
}

/// How long a file kept aside and NOT put back ("left": the name was taken)
/// stays in the trash before the expiry removes it: 90 days, three times the
/// normal trash age, while History lists it with Restore / Delete and counts
/// it in its header.
pub const KEPT_LEFT_MAX_AGE: Duration = Duration::from_secs(90 * 24 * 3600);

/// A file kept aside for an item that did not complete and that is still in
/// the trash, not put back ([`KEPT_LEFT`]): shown in History per run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptFile {
    pub run_id: u64,
    /// The item's source (identifies the item in the journal).
    pub src: String,
    /// Where it is now (in the trash).
    pub kept: String,
    /// The name it stood at (where Restore puts it).
    pub dst: String,
    /// Why it was not put back ("name taken", an error).
    pub why: Option<String>,
}

/// Every [`KeptFile`] of `journal` that still exists, oldest run first.
pub fn kept_files(journal: &Path) -> Vec<KeptFile> {
    let Ok(text) = std::fs::read_to_string(journal) else { return Vec::new() };
    kept_files_in(&text)
}

fn kept_files_in(text: &str) -> Vec<KeptFile> {
    // the last KeptBack line per item decides; an undo that put it back
    // writes an Undone line of kind "kept"
    let mut last: HashMap<(u64, String), (String, String, String, Option<String>)> = HashMap::new();
    let mut undone: HashSet<(u64, String)> = HashSet::new();
    for line in text.lines() {
        match serde_json::from_str::<JournalLine>(line) {
            Ok(JournalLine::KeptBack { run_id, src, kept, dst, state, why }) => {
                last.insert((run_id, src), (state, kept, dst, why));
            }
            Ok(JournalLine::Undone { run_id, src, kind }) if kind == KEPT_UNDONE => {
                undone.insert((run_id, src));
            }
            _ => {}
        }
    }
    let mut out: Vec<KeptFile> = last
        .into_iter()
        .filter(|(key, (state, kept, _, _))| {
            state == KEPT_LEFT && !undone.contains(key) && std::fs::symlink_metadata(kept).is_ok()
        })
        .map(|((run_id, src), (_, kept, dst, why))| KeptFile { run_id, src, kept, dst, why })
        .collect();
    out.sort_by(|a, b| (a.run_id, &a.kept).cmp(&(b.run_id, &b.kept)));
    out
}

/// What [`restore_kept_file`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptRestore {
    /// Back under this name.
    Restored(String),
    /// The name is taken (never replaced): `suggest` is a free name next to
    /// it (`name (1)`) for "Restore as".
    NameTaken { suggest: String },
}

/// The [`KeptFile`] of `run_id` at `kept`, with its recorded (dev, ino).
fn find_left(journal: &Path, run_id: u64, kept: &str) -> Result<(KeptFile, Option<(u64, u64)>), FsError> {
    let text = std::fs::read_to_string(journal).map_err(|e| FsError::from_io(&e, None))?;
    let f = kept_files_in(&text)
        .into_iter()
        .find(|f| f.run_id == run_id && f.kept == kept)
        .ok_or_else(|| FsError::with_message(fs_types::FsErrorKind::NotFound, "this kept file is no longer listed"))?;
    let key = kept_states(&text).kept.get(&(run_id, f.src.clone())).and_then(|(_, k)| k.key);
    Ok((f, key))
}

/// The file at `kept` must still be the very file kept (same dev + inode).
fn still_the_kept_file(kept: &str, key: Option<(u64, u64)>) -> Result<(), FsError> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(kept).map_err(|e| FsError::from_io(&e, None))?;
    if key.is_some_and(|k| k != (m.dev(), m.ino())) {
        return Err(FsError::with_message(
            fs_types::FsErrorKind::Busy,
            "another file has its place in the trash; nothing was changed",
        ));
    }
    Ok(())
}

fn open_writer(journal: &Path) -> Result<JournalWriter, FsError> {
    let file = OpenOptions::new().read(true).append(true).open(journal).map_err(|e| FsError::from_io(&e, None))?;
    let writer = JournalWriter { file: Mutex::new(file), line_lock: journal_lock(journal), path: journal.to_path_buf() };
    ensure_newline(&writer)?;
    Ok(writer)
}

/// History's "Restore" for a [`KeptFile`]: a no-replace rename back to its
/// name, or with `as_name` to that name in the same folder ("Restore as
/// `name (1)`").  A taken name is never replaced: [`KeptRestore::NameTaken`]
/// with a free name to offer.  Journalled as restored (with the name used).
pub fn restore_kept_file(journal: &Path, run_id: u64, kept: &str, as_name: Option<&str>) -> Result<KeptRestore, FsError> {
    let (f, key) = find_left(journal, run_id, kept)?;
    still_the_kept_file(kept, key)?;
    let dst = Path::new(&f.dst);
    let target = match as_name {
        None => dst.to_path_buf(),
        Some(n) if n.is_empty() || n == "." || n == ".." || n.contains('/') || n.contains('\0') => {
            return Err(FsError::invalid_name("not a file name"));
        }
        Some(n) => dst.parent().unwrap_or(Path::new("/")).join(n),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| FsError::from_io(&e, None))?;
    }
    match rename_noreplace(Path::new(kept), &target) {
        Ok(()) => {}
        Err(e) if e.is_exists() => {
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let free = free_in(target.parent().unwrap_or(Path::new("/")), &name);
            let suggest = free.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Ok(KeptRestore::NameTaken { suggest });
        }
        Err(e) => return Err(e),
    }
    let target = target.to_string_lossy().into_owned();
    let writer = open_writer(journal)?;
    write_line(
        &writer,
        &JournalLine::KeptBack {
            run_id,
            src: f.src,
            kept: f.kept,
            dst: target.clone(),
            state: KEPT_RESTORED.into(),
            why: None,
        },
    )?;
    Ok(KeptRestore::Restored(target))
}

/// History's "Delete" for a [`KeptFile`]: removes it for good (only the very
/// file kept) and journals it as deleted.
pub fn delete_kept_file(journal: &Path, run_id: u64, kept: &str) -> Result<(), FsError> {
    let (f, key) = find_left(journal, run_id, kept)?;
    still_the_kept_file(kept, key)?;
    std::fs::remove_file(kept).map_err(|e| FsError::from_io(&e, None))?;
    let writer = open_writer(journal)?;
    write_line(
        &writer,
        &JournalLine::KeptBack {
            run_id,
            src: f.src,
            kept: f.kept,
            dst: f.dst,
            state: KEPT_DELETED.into(),
            why: None,
        },
    )
}

/// Append one journal line and fsync it: W2 requires the intent to be durable
/// before the move, and a write failure must fail the run.
/// One process-wide lock per journal path (M3).  Two runs sharing a journal
/// must never interleave bytes inside a line, even though each `execute` has
/// its own file handle.
fn journal_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: std::sync::OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
        std::sync::OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(m.entry(path.to_path_buf()).or_default())
}

struct JournalWriter {
    file: Mutex<std::fs::File>,
    line_lock: Arc<Mutex<()>>,
    /// The journal's path: [`prune_journal`] replaces the file by a rename,
    /// so a writer whose handle no longer is the file at `path` reopens it
    /// before appending (else its lines would go to the unlinked old file).
    path: PathBuf,
}

/// Under the line lock: make sure `f` is the file now at `path`.
fn reattach(f: &mut std::fs::File, path: &Path) -> Result<(), FsError> {
    use std::os::unix::fs::MetadataExt;
    let same = match (f.metadata(), std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    };
    if !same {
        *f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)
            .map_err(|e| FsError::from_io(&e, None))?;
    }
    Ok(())
}

fn ensure_newline(writer: &JournalWriter) -> Result<(), FsError> {
    use std::io::{Read, Seek, SeekFrom};
    let _line = writer.line_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = writer.file.lock().unwrap_or_else(|e| e.into_inner());
    reattach(&mut f, &writer.path)?;
    let len = f.metadata().map_err(|e| FsError::from_io(&e, None))?.len();
    if len == 0 {
        return Ok(());
    }
    f.seek(SeekFrom::Start(len - 1))
        .map_err(|e| FsError::from_io(&e, None))?;
    let mut b = [0u8; 1];
    f.read_exact(&mut b).map_err(|e| FsError::from_io(&e, None))?;
    if b[0] != b'\n' {
        f.seek(SeekFrom::End(0))
            .map_err(|e| FsError::from_io(&e, None))?;
        f.write_all(b"\n").map_err(|e| FsError::from_io(&e, None))?;
        f.sync_data().map_err(|e| FsError::from_io(&e, None))?;
    }
    Ok(())
}

fn write_line(writer: &JournalWriter, line: &JournalLine) -> Result<(), FsError> {
    // Serialize first, then emit the whole line with one write under the
    // journal-wide lock; `to_writer` on an unbuffered File issued many small
    // writes and let concurrent runs interleave.
    let mut buf = serde_json::to_vec(line)
        .map_err(|e| FsError::with_message(fs_types::FsErrorKind::Protocol(e.to_string()), "journal"))?;
    buf.push(b'\n');
    let _line = writer
        .line_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut w = writer
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reattach(&mut w, &writer.path)?;
    w.write_all(&buf).map_err(|e| FsError::from_io(&e, None))?;
    w.sync_data().map_err(|e| FsError::from_io(&e, None))?;
    Ok(())
}

/// A file a run moved aside before replacing its name.
#[derive(Clone)]
struct Kept {
    path: String,
    size: u64,
    key: Option<(u64, u64)>,
    /// The name it stood at (where it goes back).
    dst: String,
}

type MetaTuple = (u64, Option<i64>, Option<(u64, u64)>);

fn meta_of(path: &BPath) -> Option<MetaTuple> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.to_bytes();
    let os = std::ffi::OsStr::from_bytes(&bytes);
    let m = std::fs::metadata(std::path::Path::new(os)).ok()?;
    use std::os::unix::fs::MetadataExt;
    Some((
        m.len(),
        Some(m.mtime() * 1_000_000_000 + m.mtime_nsec()),
        Some((m.dev(), m.ino())),
    ))
}

fn local_location(path: &str) -> Result<Location, FsError> {
    if path.is_empty() {
        return Err(FsError::invalid_name("empty sort path"));
    }
    let p = BPath::parse_normalizing(path.as_bytes()).map_err(|e| {
        FsError::invalid_name(format!("bad sort path {path:?}: {e}"))
    })?;
    if p.is_root() {
        return Err(FsError::invalid_name("refusing the filesystem root"));
    }
    Ok(Location::new(RootSpec::Local, p))
}

#[derive(Serialize, Deserialize)]
pub enum JournalLine {
    Start(RunHeader),
    /// Written and fsynced before the filesystem operation.  `replaced`: a
    /// file stood at `dst` when the item ran and was moved to `kept` (its
    /// size and (dev, ino) then) before the run's file took its name.  Old
    /// journals have `replaced` without `kept`: that file was overwritten.
    Intent {
        run_id: u64,
        #[serde(default)]
        op: String,
        src: String,
        dst: Option<String>,
        #[serde(default)]
        replaced: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept_size: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept_key: Option<(u64, u64)>,
    },
    /// Written after the operation, with the resulting metadata (`kept`:
    /// where the file it replaced went, as in the intent).
    Done {
        run_id: u64,
        #[serde(default)]
        op: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<String>,
        src: String,
        dst: Option<String>,
        outcome: String,
        error: Option<String>,
        #[serde(default)]
        size: Option<u64>,
        #[serde(default)]
        mtime_ns: Option<i64>,
        #[serde(default)]
        key: Option<(u64, u64)>,
    },
    /// A directory this run actually created (dev, ino recorded).
    Dir {
        run_id: u64,
        path: String,
        #[serde(default)]
        key: Option<(u64, u64)>,
    },
    /// Marks one item as undone so a second undo is a no-op.
    Undone {
        run_id: u64,
        src: String,
        kind: String,
    },
    /// M1: what became of the file an item kept aside when the item did not
    /// complete (`state`: [`KEPT_RESTORED`], [`KEPT_LEFT`] with `why`,
    /// [`KEPT_NOT_MOVED`], [`KEPT_REPLACED`]).
    KeptBack {
        run_id: u64,
        src: String,
        kept: String,
        dst: String,
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
}

/// Files an undo put back, as `src path -> (size, mtime_ns)` at the time of
/// the run.  An on-arrival rule must not sort such a file again (undo would
/// otherwise be undone at once by the watcher) while it is unchanged; once
/// its size or mtime changes it is an ordinary file again.
pub fn undone_files(journal: &Path) -> HashMap<String, (u64, Option<i64>)> {
    let Ok(text) = std::fs::read_to_string(journal) else {
        return HashMap::new();
    };
    let mut done: HashMap<(u64, String), (u64, Option<i64>)> = HashMap::new();
    let mut out = HashMap::new();
    for line in text.lines() {
        match serde_json::from_str::<JournalLine>(line) {
            Ok(JournalLine::Done { run_id, src, size: Some(size), mtime_ns, outcome, .. }) if outcome == "done" => {
                done.insert((run_id, src), (size, mtime_ns));
            }
            Ok(JournalLine::Undone { run_id, src, kind }) if kind != KEPT_UNDONE => {
                if let Some(v) = done.get(&(run_id, src.clone())) {
                    out.insert(src, *v);
                }
            }
            _ => {}
        }
    }
    out
}

/// Drops listed files that [`undone_files`] says an undo put back unchanged.
pub fn drop_undone(listing: Vec<ListedFile>, undone: &HashMap<String, (u64, Option<i64>)>) -> Vec<ListedFile> {
    if undone.is_empty() {
        return listing;
    }
    listing
        .into_iter()
        .filter(|f| undone.get(&f.path) != Some(&(f.size, f.mtime_ns)))
        .collect()
}

/// A fresh run id for `journal`: larger than every id already in it, larger
/// than any id this process handed out for it, and at least the wall clock in
/// milliseconds (so ids stay readable as times).  One allocator per journal
/// path, shared by manual runs and every sort-on-arrival watcher (R19-5: two
/// watchers with their own clock-seeded counters reused ids, and undo of one
/// rule's run moved the other rule's files back).
pub fn allocate_run_id(journal: &Path) -> u64 {
    static LAST: std::sync::OnceLock<Mutex<HashMap<PathBuf, u64>>> = std::sync::OnceLock::new();
    let map = LAST.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    let in_journal = max_run_id(journal).map(|m| m + 1).unwrap_or(0);
    let handed = map.get(journal).map(|m| m + 1).unwrap_or(0);
    let id = now.max(in_journal).max(handed).max(1);
    map.insert(journal.to_path_buf(), id);
    id
}

/// The largest run id any line of `journal` names (torn lines are skipped).
fn max_run_id(journal: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(journal).ok()?;
    text.lines()
        .filter_map(|l| serde_json::from_str::<JournalLine>(l).ok())
        .map(|l| match l {
            JournalLine::Start(h) => h.run_id,
            JournalLine::Intent { run_id, .. }
            | JournalLine::Done { run_id, .. }
            | JournalLine::Dir { run_id, .. }
            | JournalLine::Undone { run_id, .. }
            | JournalLine::KeptBack { run_id, .. } => run_id,
        })
        .max()
}

/// History older than this is dropped by [`prune_journal`].
pub const JOURNAL_MAX_AGE: Duration = Duration::from_secs(90 * 24 * 3600);

fn line_run_id(l: &JournalLine) -> u64 {
    match l {
        JournalLine::Start(h) => h.run_id,
        JournalLine::Intent { run_id, .. }
        | JournalLine::Done { run_id, .. }
        | JournalLine::Dir { run_id, .. }
        | JournalLine::Undone { run_id, .. }
        | JournalLine::KeptBack { run_id, .. } => *run_id,
    }
}

/// Drops every run older than `max_age` at `now` from the journal (a run id
/// is its start time in milliseconds) and returns how many runs went.  Kept
/// whatever their age: a run whose trash folder (`…/<run id>` among its
/// destinations) is not definitely gone — it can still be undone; a volume
/// that is unmounted or unreadable right now keeps it — and a run with an
/// undone item whose file still sits unchanged where the undo put it (the
/// on-arrival rules read those lines to leave such a file alone,
/// [`undone_files`]).  Torn lines stay.  The file is rewritten atomically
/// (temporary file, fsync, rename) under the journal's line lock; writers
/// that still hold the old file reopen it before their next line.
pub fn prune_journal(journal: &Path, now: SystemTime, max_age: Duration) -> Result<usize, FsError> {
    use std::os::unix::fs::MetadataExt;
    let lock = journal_lock(journal);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    remove_prune_leftovers(journal);
    let text = match std::fs::read_to_string(journal) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(FsError::from_io(&e, None)),
    };
    let now_ms = now.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let cutoff = now_ms.saturating_sub(max_age.as_millis() as u64);
    let parsed: Vec<(&str, Option<JournalLine>)> =
        text.lines().map(|l| (l, serde_json::from_str::<JournalLine>(l).ok())).collect();
    let mut old: BTreeSet<u64> = BTreeSet::new();
    for (_, l) in &parsed {
        if let Some(l) = l {
            let id = line_run_id(l);
            if id < cutoff {
                old.insert(id);
            }
        }
    }
    if old.is_empty() {
        return Ok(0);
    }
    // Runs that must stay.
    let mut keep: HashSet<u64> = HashSet::new();
    let mut done_meta: HashMap<(u64, String), (u64, Option<i64>)> = HashMap::new();
    for (_, l) in &parsed {
        match l {
            Some(JournalLine::Start(h)) if old.contains(&h.run_id) => {
                let id = h.run_id.to_string();
                if h.dest_roots.iter().any(|d| {
                    let p = Path::new(d);
                    p.file_name().map(|n| n == id.as_str()).unwrap_or(false) && !trash_surely_gone(p)
                }) {
                    keep.insert(h.run_id);
                }
            }
            Some(JournalLine::Done { run_id, src, size: Some(size), mtime_ns, outcome, .. })
                if outcome == "done" && old.contains(run_id) =>
            {
                done_meta.insert((*run_id, src.clone()), (*size, *mtime_ns));
            }
            Some(JournalLine::Undone { run_id, src, .. }) if old.contains(run_id) => {
                if let Some((size, mtime)) = done_meta.get(&(*run_id, src.clone())) {
                    if let Ok(m) = std::fs::metadata(src) {
                        let m_ns = Some(m.mtime() * 1_000_000_000 + m.mtime_nsec());
                        if m.len() == *size && m_ns == *mtime {
                            keep.insert(*run_id);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let drop: BTreeSet<u64> = old.into_iter().filter(|id| !keep.contains(id)).collect();
    if drop.is_empty() {
        return Ok(0);
    }
    let mut out = String::with_capacity(text.len());
    for (raw, l) in &parsed {
        if let Some(l) = l {
            if drop.contains(&line_run_id(l)) {
                continue;
            }
        }
        out.push_str(raw);
        out.push('\n');
    }
    let dir = journal.parent().unwrap_or(Path::new("."));
    let name = journal.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.prune-{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(out.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, journal)?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(FsError::from_io(&e, None));
    }
    Ok(drop.len())
}

/// Temporary files an interrupted prune left next to the journal
/// (`.<journal name>.prune-<pid>`): ours (this process holds the journal
/// lock, so none of ours is in use) and any older than a minute (another
/// process's prune finishes in far less).
fn remove_prune_leftovers(journal: &Path) {
    let dir = journal.parent().unwrap_or(Path::new("."));
    let Some(name) = journal.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
    let prefix = format!(".{name}.prune-");
    let own = format!("{prefix}{}", std::process::id());
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = fname.strip_prefix(&prefix) else { continue };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let stale = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(60));
        if fname == own || stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A kept file that is definitely gone: not there, while its run folder is
/// (a file removed from it) or that folder is surely gone too.
fn kept_surely_gone(kept: &Path) -> bool {
    match std::fs::symlink_metadata(kept) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return false,
    }
    match kept.parent() {
        Some(run_dir) => run_dir.is_dir() || trash_surely_gone(run_dir),
        None => false,
    }
}

/// True only when a run's trash folder (`<volume>/.blazer-trash/<run id>`) is
/// definitely gone: looking it up says NotFound while its volume root (the
/// folder holding the trash root) is there and readable.  An unmounted SD
/// card, a volume not readable right now, or any other error keeps the run
/// (and so its undo and its trash, which expiry finds through the journal).
fn trash_surely_gone(run_dir: &Path) -> bool {
    match std::fs::symlink_metadata(run_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return false,
    }
    let Some(volume) = run_dir.parent().and_then(|t| t.parent()) else {
        return false;
    };
    match std::fs::metadata(volume) {
        Ok(m) if m.is_dir() => std::fs::read_dir(volume).is_ok(),
        _ => false,
    }
}

/// When a file that is rejected now only for being younger than the rule's
/// minimum age becomes old enough to match (its mtime + the minimum age);
/// None if the rule has no minimum age, the file already matches, or it
/// would not match even then (wrong type, too big, …).
pub fn ripe_at(cm: &CompiledMatcher, f: &FileFacts, now: SystemTime) -> Option<SystemTime> {
    let min = cm.min_age_ms?;
    if matches(cm, f, now) != MatchVerdict::Reject(RejectReason::Age) {
        return None;
    }
    let at = f.mtime.checked_add(Duration::from_millis(min))?;
    if at <= now {
        return None;
    }
    (matches(cm, f, at) == MatchVerdict::Match).then_some(at)
}

/// The earliest [`ripe_at`] over a listing.
pub fn next_ripe(rule: &SortRule, listing: &[ListedFile], now: SystemTime) -> Option<SystemTime> {
    let cm = compile(&rule.matcher).ok()?;
    cm.min_age_ms?;
    listing.iter().filter_map(|f| ripe_at(&cm, &facts_of(f), now)).min()
}

fn facts_of(f: &ListedFile) -> FileFacts {
    FileFacts {
        name: f.path.rsplit('/').next().unwrap_or_default().to_string(),
        rel_path: f.rel_path.clone(),
        size: f.size,
        mtime: f.mtime,
        hidden_path: f.hidden,
    }
}

/// Runs a plan made earlier (a preview) exactly: every item whose source
/// changed since — gone, or size or mtime differ — is taken out and its path
/// returned, so the run never acts on a file the owner did not see as it was.
pub fn drop_stale(p: &mut Plan) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    let mut stale = Vec::new();
    p.items.retain(|it| {
        let same = match std::fs::symlink_metadata(&it.src) {
            Ok(m) if m.is_file() => {
                m.len() == it.size
                    && it.mtime_ns.map(|ns| ns == m.mtime() * 1_000_000_000 + m.mtime_nsec()).unwrap_or(true)
            }
            _ => false,
        };
        if !same {
            stale.push(it.src.clone());
        }
        same
    });
    stale
}

/// A Delete plan previewed into `from` (a placeholder run folder) moved to
/// its real run folder `to`: every destination, created folder and the trash
/// root below `from` is rewritten.
pub fn rebase_trash(p: &mut Plan, from: &str, to: &str) {
    let from = from.trim_end_matches('/');
    let to = to.trim_end_matches('/');
    let swap = |s: &str| -> String {
        if s == from {
            to.to_string()
        } else if let Some(rest) = s.strip_prefix(&format!("{from}/")) {
            format!("{to}/{rest}")
        } else {
            s.to_string()
        }
    };
    for it in &mut p.items {
        it.dst = swap(&it.dst);
        it.conflict = match &it.conflict {
            ConflictOutcome::Proceed(x) => ConflictOutcome::Proceed(PathBuf::from(swap(&x.to_string_lossy()))),
            ConflictOutcome::Overwrite(x) => ConflictOutcome::Overwrite(PathBuf::from(swap(&x.to_string_lossy()))),
            ConflictOutcome::Skip(x) => ConflictOutcome::Skip(PathBuf::from(swap(&x.to_string_lossy()))),
        };
    }
    for d in &mut p.created_dirs {
        *d = swap(d);
    }
    for d in &mut p.dest_roots {
        *d = swap(d);
    }
    if let Some(t) = &p.trash {
        p.trash = Some(swap(t));
    }
}

/// One run of a journal, for a history list: what it was, what it did, and
/// whether an undo has already touched it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RunSummary {
    pub run_id: u64,
    pub rule_id: RuleId,
    pub rule_name: String,
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Items an undo already restored or removed.
    pub undone: usize,
    /// "move", "copy", "trash" or "delete" (from the first item), empty when
    /// unknown.
    pub op: String,
    /// Items that replaced a file (kept in the trash, undo puts it back).
    pub replaced: usize,
    /// M1: files kept aside for items that did not complete and NOT put back
    /// (the name was taken by then, or an error) that are still in the trash:
    /// listed in `kept_files` (History: Restore / Delete), expired after
    /// [`KEPT_LEFT_MAX_AGE`]; undo puts them back once the name is free.
    pub kept_aside: usize,
    /// Those files, one by one.
    pub kept_files: Vec<KeptFile>,
    /// Replaced files whose kept copy is gone (trash expired or emptied):
    /// undo cannot put those back.
    pub kept_gone: usize,
    /// Items an unattended run of the round-4 interim gate did not replace
    /// ([`HELD_FOR_ENGINE_FIX`], older journals only); also in `skipped`.
    pub held: usize,
}

/// Every run in `journal`, newest first.  Torn lines are skipped, never fatal
/// (NEW-2).  A missing journal is an empty history.
pub fn journal_runs(journal: &Path) -> Result<Vec<RunSummary>, FsError> {
    let text = match std::fs::read_to_string(journal) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(FsError::from_io(&e, None)),
    };
    let mut runs: Vec<RunSummary> = Vec::new();
    let mut at: HashMap<u64, usize> = HashMap::new();
    let mut replaced_kept: Vec<(u64, String, String)> = Vec::new();
    let mut kept_undone: HashSet<(u64, String)> = HashSet::new();
    fn slot<'a>(runs: &'a mut Vec<RunSummary>, at: &mut HashMap<u64, usize>, id: u64) -> &'a mut RunSummary {
        let i = *at.entry(id).or_insert_with(|| {
            runs.push(RunSummary { run_id: id, ..Default::default() });
            runs.len() - 1
        });
        &mut runs[i]
    }
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<JournalLine>(line) else { continue };
        match v {
            JournalLine::Start(h) => {
                let r = slot(&mut runs, &mut at, h.run_id);
                r.rule_id = h.rule_id;
                r.rule_name = h.rule_name;
            }
            JournalLine::Done { run_id, op, outcome, kept, src, error, .. } => {
                let r = slot(&mut runs, &mut at, run_id);
                if error.as_deref() == Some(HELD_FOR_ENGINE_FIX) {
                    r.held += 1;
                }
                if r.op.is_empty() {
                    r.op = op;
                }
                if let (Some(k), true) = (kept, outcome == "done") {
                    r.replaced += 1;
                    replaced_kept.push((run_id, src, k));
                }
                match outcome.as_str() {
                    "done" => r.done += 1,
                    "skipped" => r.skipped += 1,
                    _ => r.failed += 1,
                }
            }
            JournalLine::Undone { run_id, kind, src } => {
                if kind != KEPT_UNDONE {
                    slot(&mut runs, &mut at, run_id).undone += 1;
                } else {
                    kept_undone.insert((run_id, src));
                }
            }
            JournalLine::KeptBack { .. } | JournalLine::Intent { .. } | JournalLine::Dir { .. } => {}
        }
    }
    // the LAST KeptBack state per item decides (a later restore by undo is
    // an Undone line); only files still in the trash count
    for f in kept_files_in(&text) {
        let r = slot(&mut runs, &mut at, f.run_id);
        r.kept_aside += 1;
        r.kept_files.push(f);
    }
    for (run_id, src, k) in replaced_kept {
        if kept_undone.contains(&(run_id, src)) {
            continue;
        }
        if kept_surely_gone(Path::new(&k)) {
            slot(&mut runs, &mut at, run_id).kept_gone += 1;
        }
    }
    runs.sort_by(|a, b| b.run_id.cmp(&a.run_id));
    Ok(runs)
}

#[derive(Debug, Default)]
pub struct UndoReport {
    pub restored: usize,
    pub deleted_copies: usize,
    /// A copy whose destination no longer matches what the run wrote (D2):
    /// it was edited, so undo refuses to delete it.
    pub modified: usize,
    pub failed: usize,
    pub removed_dirs: usize,
    /// Files this run replaced that undo cannot put back: an older run that
    /// overwrote them, or the kept copy is gone (trash emptied or expired).
    pub lost_overwrites: usize,
    /// Files this run replaced (kept in the trash) put back under their name.
    pub restored_replaced: usize,
    /// Lines that could not be parsed (a torn write).  They are skipped; the
    /// runs whose records are complete are still undone.
    pub unparsable: usize,
}

/// `Undone.kind` of a replaced file put back (the item's own undo line has
/// the op as its kind).
const KEPT_UNDONE: &str = "kept";

/// Puts the file a run replaced (`kept`, in the trash) back at `dst`: only
/// when `dst` is free, and only the very file kept (size and (dev, ino) as
/// journalled).  Recorded with an `Undone` line of kind [`KEPT_UNDONE`].
#[allow(clippy::too_many_arguments)]
fn restore_kept(
    backend: &dyn Backend,
    writer: &JournalWriter,
    run_id: u64,
    it: &IntentRec,
    kept: &str,
    dst: &str,
    item_failed: bool,
    report: &mut UndoReport,
) -> Result<(), FsError> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let (Ok(kept_b), Ok(dst_b)) = (BPath::parse_normalizing(kept.as_bytes()), BPath::parse_normalizing(dst.as_bytes())) else {
        report.failed += 1;
        return Ok(());
    };
    if kept_b.is_root() || dst_b.is_root() {
        report.failed += 1;
        return Ok(());
    }
    let st = match backend.stat(&kept_b, false, &cx) {
        Ok(st) => st,
        Err(e) if e.is_not_found() => {
            // already back under its name (the very file kept): not lost
            let back = it.kept_key.is_some_and(|(a, b)| {
                backend.stat(&dst_b, false, &cx).ok().and_then(|s| s.key) == Some(fs_types::FileKey::new(a, b))
            });
            if !back {
                report.lost_overwrites += 1;
            }
            return Ok(());
        }
        Err(_) => {
            report.failed += 1;
            return Ok(());
        }
    };
    let same = it.kept_size.is_none_or(|s| s == st.size)
        && it.kept_key.is_none_or(|(a, b)| st.key == Some(fs_types::FileKey::new(a, b)));
    if !same {
        report.modified += 1;
        report.failed += 1;
        return Ok(());
    }
    if backend.stat(&dst_b, false, &cx).is_ok() {
        // The name is taken (the run's file is still there, or a new one):
        // the kept file stays in the trash (counted once with its item).
        if !item_failed {
            report.failed += 1;
        }
        return Ok(());
    }
    let opts = fs_backend::CopyOpts {
        preserve: fs_backend::Preserve::Basic,
        replace: false,
        fsync: true,
        follow_links: false,
        atomic_replace: true,
    };
    let mut prog = |_: u64| {};
    match fs_backend::move_node(backend, &kept_b, backend, &dst_b, &opts, &cx, &mut prog) {
        Ok(_) => {
            report.restored_replaced += 1;
            write_line(writer, &JournalLine::Undone { run_id, src: it.src.clone(), kind: KEPT_UNDONE.into() })?;
        }
        Err(_) => report.failed += 1,
    }
    Ok(())
}

struct IntentRec {
    src: String,
    dst: Option<String>,
    op: String,
    replaced: bool,
    kept: Option<String>,
    kept_size: Option<u64>,
    kept_key: Option<(u64, u64)>,
}

struct DoneRec {
    outcome: String,
    /// The destination actually written (H2), which may differ from the
    /// planned name after a runtime rename.
    dst: Option<String>,
    size: Option<u64>,
    mtime_ns: Option<i64>,
    key: Option<(u64, u64)>,
    kept: Option<String>,
}

/// Undo exactly one run.  Moves — and deletes into the trash (op `trash`) —
/// are restored through `move_node` (cross-volume safe), copies are deleted
/// only on an exact metadata match, a hard DELETE is refused,
/// and every successful item records an `Undone` line so a second undo is a
/// no-op.  Only directories this run created are removed, and only while they
/// still have the recorded (dev, ino).
pub fn undo(
    journal: &Path,
    backend: &dyn Backend,
    cx: &OpCtx<'_>,
    run_id: u64,
) -> Result<UndoReport, FsError> {
    let text = std::fs::read_to_string(journal).map_err(|e| FsError::from_io(&e, None))?;
    let mut report = UndoReport::default();
    let mut intents: Vec<IntentRec> = Vec::new();
    let mut dones: HashMap<String, DoneRec> = HashMap::new();
    let mut dirs: Vec<(String, Option<fs_types::FileKey>)> = Vec::new();
    let mut undone: HashSet<String> = HashSet::new();
    let mut undone_kept: HashSet<String> = HashSet::new();
    let lines: Vec<&str> = text.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let v = match serde_json::from_str::<JournalLine>(line) {
            Ok(v) => v,
            // NEW-2: a short write can tear any line.  Skip it and report it;
            // other runs in this journal remain undoable.
            Err(_) => {
                let _ = idx;
                report.unparsable += 1;
                continue;
            }
        };
        match v {
            JournalLine::Start(_) => {}
            JournalLine::Intent {
                run_id: r,
                op,
                src,
                dst,
                replaced,
                kept,
                kept_size,
                kept_key,
            } if r == run_id => {
                // The last intent for a source carries the resolved target.
                let rec = IntentRec { src, dst, op, replaced, kept, kept_size, kept_key };
                if let Some(pos) = intents.iter().position(|x| x.src == rec.src) {
                    intents[pos] = rec;
                } else {
                    intents.push(rec);
                }
            }
            JournalLine::Done {
                run_id: r,
                op,
                src,
                dst,
                outcome,
                size,
                mtime_ns,
                key,
                kept,
                ..
            } if r == run_id => {
                // A torn Intent is reconstructed from a complete Done line,
                // so the run is still undone as far as its Done lines prove.
                if (outcome == "done" || kept.is_some()) && !intents.iter().any(|x| x.src == src) {
                    intents.push(IntentRec {
                        src: src.clone(),
                        dst: dst.clone(),
                        op,
                        replaced: kept.is_some(),
                        kept: kept.clone(),
                        kept_size: None,
                        kept_key: None,
                    });
                }
                dones.insert(
                    src,
                    DoneRec { outcome, dst, size, mtime_ns, key, kept },
                );
            }
            JournalLine::Dir { run_id: r, path, key } if r == run_id => {
                dirs.push((path, key.map(|(a, b)| fs_types::FileKey::new(a, b))));
            }
            JournalLine::Undone { run_id: r, src, kind } if r == run_id => {
                if kind == KEPT_UNDONE {
                    undone_kept.insert(src);
                } else {
                    undone.insert(src);
                }
            }
            // put back when its item failed, or never moved: nothing for
            // undo to restore (a file LEFT in the trash still is)
            JournalLine::KeptBack { run_id: r, src, state, .. }
                if r == run_id && (state == KEPT_RESTORED || state == KEPT_NOT_MOVED) =>
            {
                undone_kept.insert(src);
            }
            _ => {}
        }
    }
    let writer = OpenOptions::new()
        .append(true)
        .open(journal)
        .map_err(|e| FsError::from_io(&e, None))?;
    let writer = Arc::new(JournalWriter {
        file: Mutex::new(writer),
        line_lock: journal_lock(journal),
        path: journal.to_path_buf(),
    });

    for it in intents.iter().rev() {
        let kept = dones.get(&it.src).and_then(|d| d.kept.clone()).or_else(|| it.kept.clone());
        let failed_before = report.failed;
        'item: {
            if undone.contains(&it.src) {
                break 'item;
            }
            if it.op == "delete" {
                // The design makes DELETE permanent; undo refuses it.
                report.failed += 1;
                break 'item;
            }
            let done = dones.get(&it.src);
            // H2: the done line records the destination actually written; the
            // intent is only a fallback for a run that died mid-operation.
            let Some(dst) = done.and_then(|d| d.dst.as_ref()).or(it.dst.as_ref()) else {
                report.failed += 1;
                break 'item;
            };
            let Ok(src_b) = BPath::parse_normalizing(it.src.as_bytes()) else {
                report.failed += 1;
                break 'item;
            };
            let Ok(dst_b) = BPath::parse_normalizing(dst.as_bytes()) else {
                report.failed += 1;
                break 'item;
            };
            if src_b.is_root() || dst_b.is_root() {
                report.failed += 1;
                break 'item;
            }
            let completed = match done {
                Some(d) => d.outcome == "done",
                None => {
                    // Intent-only: the process died between the rename and the
                    // done line.  Ask the filesystem where the file is.
                    let src_exists = backend.stat(&src_b, false, cx).is_ok();
                    let dst_exists = backend.stat(&dst_b, false, cx).is_ok();
                    !src_exists && dst_exists
                }
            };
            if !completed {
                break 'item;
            }
            let src_exists = backend.stat(&src_b, false, cx).is_ok();
            let dst_exists = backend.stat(&dst_b, false, cx).is_ok();
            if !dst_exists {
                if src_exists {
                    write_line(
                        &writer,
                        &JournalLine::Undone {
                            run_id,
                            src: it.src.clone(),
                            kind: it.op.clone(),
                        },
                    )?;
                } else {
                    report.failed += 1;
                }
                break 'item;
            }
            // H2: never move a file that is not the one this run wrote.  The done
            // line's key/size is the identity check; a mismatch means the user
            // replaced or edited it, so undo refuses instead of moving the wrong
            // file back into the source folder.
            if it.op != "copy" {
                if let Some(d) = done {
                    if d.outcome == "done" {
                        let cur = backend.stat(&dst_b, false, cx).ok();
                        let same = match (cur, d.size, d.key) {
                            (Some(st), Some(size), Some((ka, kb))) => {
                                st.size == size && st.key == Some(fs_types::FileKey::new(ka, kb))
                            }
                            (Some(st), Some(size), None) => {
                                st.size == size
                                    && (d.mtime_ns.is_none() || st.mtime_ns == d.mtime_ns)
                            }
                            _ => false,
                        };
                        if !same {
                            report.modified += 1;
                            report.failed += 1;
                            break 'item;
                        }
                    }
                }
            }
            if it.op == "copy" {
                // D2: delete the copy only if it is still exactly what we wrote.
                let want = done.and_then(|d| match (d.size, d.key) {
                    (Some(size), Some(key)) => Some((size, d.mtime_ns, key)),
                    _ => None,
                });
                let matches = match (want, backend.stat(&dst_b, false, cx).ok()) {
                    (Some((size, mtime, (ka, kb))), Some(st)) => {
                        st.size == size
                            && st.mtime_ns == mtime
                            && st.key == Some(fs_types::FileKey::new(ka, kb))
                    }
                    _ => false,
                };
                if !matches {
                    report.modified += 1;
                    report.failed += 1;
                    break 'item;
                }
                match backend.remove(&dst_b, false, cx) {
                    Ok(()) => {
                        report.deleted_copies += 1;
                        write_line(
                            &writer,
                            &JournalLine::Undone {
                                run_id,
                                src: it.src.clone(),
                                kind: it.op.clone(),
                            },
                        )?;
                    }
                    Err(_) => report.failed += 1,
                }
                break 'item;
            }
            // Move: restore through move_node so an EXDEV sort still undoes.
            if src_exists {
                // The original slot is occupied; never overwrite it.
                report.failed += 1;
                break 'item;
            }
            if let Some(parent) = src_b.parent() {
                if backend.stat(&parent, false, cx).is_err() {
                    let _ = backend.mkdir(&parent, None, cx);
                }
            }
            let opts = fs_backend::CopyOpts {
                preserve: fs_backend::Preserve::Basic,
                replace: false,
                fsync: true,
                follow_links: false,
                atomic_replace: true,
            };
            let token = CancelToken::new();
            let ucx = OpCtx::new(&token);
            let mut prog = |_: u64| {};
            match fs_backend::move_node(backend, &dst_b, backend, &src_b, &opts, &ucx, &mut prog) {
                Ok(_) => {
                    report.restored += 1;
                    write_line(
                        &writer,
                        &JournalLine::Undone {
                            run_id,
                            src: it.src.clone(),
                            kind: it.op.clone(),
                        },
                    )?;
                }
                Err(_) => report.failed += 1,
            }
        }
        // The file this run replaced goes back to its name once that name
        // is free again (the run's file moved back, its copy removed, or
        // gone) — never over anything, and only the very file kept.
        if let Some(kept) = kept {
            if !undone_kept.contains(&it.src) {
                let dst = dones.get(&it.src).and_then(|d| d.dst.clone()).or_else(|| it.dst.clone());
                if let Some(dst) = dst {
                    let item_failed = report.failed > failed_before;
                    restore_kept(backend, &writer, run_id, it, &kept, &dst, item_failed, &mut report)?;
                }
            }
        } else if it.replaced && dones.get(&it.src).is_some_and(|d| d.outcome == "done") {
            // an older journal: that file was overwritten, nothing kept
            report.lost_overwrites += 1;
        }
    }

    dirs.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
    for (d, key) in dirs {
        let Ok(p) = BPath::parse_normalizing(d.as_bytes()) else {
            continue;
        };
        if p.is_root() {
            continue;
        }
        let token = CancelToken::new();
        let ucx = OpCtx::new(&token);
        if backend.remove_dir_checked(&p, key, &ucx).is_ok() {
            report.removed_dirs += 1;
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Sort on arrival (7.6)

#[derive(Debug, Clone)]
struct Candidate {
    last_event: SystemTime,
    first_stat: Option<(u64, Option<i64>, Option<fs_types::FileKey>, SystemTime)>,
    /// A zero-byte file is "not ready": looked at again at `.1` (backoff
    /// `.2`), given up at `empty_max` after `.0` (the catch-up covers it).
    empty: Option<(SystemTime, SystemTime, Duration)>,
}

#[derive(Debug)]
pub struct ArrivalTracker {
    pub quiet: Duration,
    pub settle: Duration,
    pub allow_empty: bool,
    candidates: HashMap<String, Candidate>,
    pub suppressed: HashSet<String>,
    /// How long a zero-byte file is waited for (then left to the catch-up).
    pub empty_max: Duration,
}

/// Default [`ArrivalTracker::empty_max`].
pub const EMPTY_MAX_WAIT: Duration = Duration::from_secs(30);

impl ArrivalTracker {
    pub fn new(quiet: Duration, settle: Duration) -> Self {
        ArrivalTracker {
            quiet,
            settle,
            allow_empty: false,
            candidates: HashMap::new(),
            suppressed: HashSet::new(),
            empty_max: EMPTY_MAX_WAIT,
        }
    }

    pub fn on_change(&mut self, path: &str, now: SystemTime) -> bool {
        if self.suppressed.contains(path) || is_incomplete_name(path.rsplit('/').next().unwrap_or(path)) {
            return false;
        }
        self.candidates
            .insert(path.to_string(), Candidate { last_event: now, first_stat: None, empty: None });
        true
    }

    /// Paths whose quiet period has elapsed and are ready for the settle check.
    pub fn due(&self, now: SystemTime) -> Vec<String> {
        self.candidates
            .iter()
            .filter(|(_, c)| {
                now.duration_since(c.last_event)
                    .map(|d| d >= self.quiet)
                    .unwrap_or(false)
                    && c.empty.is_none_or(|(_, at, _)| at <= now)
            })
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Feed two identical stat reads at least `settle` apart.  Returns true
    /// once the file is complete.
    pub fn confirm(
        &mut self,
        path: &str,
        now: SystemTime,
        size: u64,
        mtime_ns: Option<i64>,
        key: Option<fs_types::FileKey>,
    ) -> bool {
        let Some(c) = self.candidates.get_mut(path) else {
            return false;
        };
        if size == 0 && !self.allow_empty {
            // Not ready (still being created): looked at again with a
            // growing backoff, never in the busy 150 ms loop, and it does
            // not hold the batch up; past `empty_max` it is dropped (an
            // event brings it back, else the catch-up sorts it).
            let (since, _, step) = c.empty.unwrap_or((now, now, self.quiet / 2));
            if now.duration_since(since).unwrap_or_default() >= self.empty_max {
                self.candidates.remove(path);
                return false;
            }
            let step = (step * 2).max(Duration::from_millis(100)).min(self.empty_max);
            c.empty = Some((since, now + step, step));
            c.first_stat = None;
            return false;
        }
        c.empty = None;
        match c.first_stat {
            None => {
                c.first_stat = Some((size, mtime_ns, key, now));
                false
            }
            Some((s, m, k, at)) => {
                let same = s == size && m == mtime_ns && k == key;
                let elapsed = now.duration_since(at).map(|d| d >= self.settle).unwrap_or(false);
                if same && elapsed {
                    self.candidates.remove(path);
                    true
                } else if !same {
                    c.first_stat = Some((size, mtime_ns, key, now));
                    false
                } else {
                    false
                }
            }
        }
    }

    pub fn overflow(&mut self) {
        self.candidates.clear();
    }

    /// Stops waiting for `path` (it is gone, or no longer a file).
    pub fn forget(&mut self, path: &str) {
        self.candidates.remove(path);
    }

    /// No file is waiting to settle (zero-byte files waiting on their
    /// backoff do not count): the watcher may sleep until the next event or
    /// [`ArrivalTracker::next_wake`], and a batch need not wait.
    pub fn is_idle(&self) -> bool {
        self.candidates.values().all(|c| c.empty.is_some())
    }

    /// When the earliest zero-byte file is to be looked at again.
    pub fn next_wake(&self) -> Option<SystemTime> {
        self.candidates.values().filter_map(|c| c.empty.map(|(_, at, _)| at)).min()
    }

    pub fn suppress(&mut self, path: &str) {
        self.suppressed.insert(path.to_string());
    }

    pub fn clear_suppressed(&mut self) {
        self.suppressed.clear();
    }
}

/// Test-only helper: run the tracker over a real fs-local watcher until one
/// file settles, then return it.
pub fn watch_one_for_test(
    dir: &Path,
    quiet: Duration,
    settle: Duration,
    timeout: Duration,
) -> Option<PathBuf> {
    let backend = fs_local::LocalBackend::new();
    let bp = BPath::parse_normalizing(dir.as_os_str().as_encoded_bytes()).ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let guard = backend
        .watch(
            &bp,
            Box::new(move |diff| {
                for e in diff.added.iter().chain(diff.changed.iter()) {
                    let _ = tx.send(e.name.clone());
                }
            }),
        )
        .ok()?;
    let start = std::time::Instant::now();
    let mut tracker = ArrivalTracker::new(quiet, settle);
    while start.elapsed() < timeout {
        if let Ok(name) = rx.recv_timeout(Duration::from_millis(100)) {
            let path = dir.join(String::from_utf8_lossy(&name).to_string());
            let ps = path.to_string_lossy().into_owned();
            tracker.on_change(&ps, SystemTime::now());
            std::thread::sleep(quiet);
            let meta = std::fs::metadata(&path).ok()?;
            let a = (meta.len(), meta.mtime_ns(), meta.ino_key());
            let ok1 = tracker.confirm(&ps, SystemTime::now(), a.0, a.1, a.2);
            std::thread::sleep(settle);
            let meta = std::fs::metadata(&path).ok()?;
            let b = (meta.len(), meta.mtime_ns(), meta.ino_key());
            let ok2 = tracker.confirm(&ps, SystemTime::now(), b.0, b.1, b.2);
            if ok1 || ok2 {
                drop(guard);
                return Some(path);
            }
        }
    }
    drop(guard);
    None
}

trait MetaExt {
    fn mtime_ns(&self) -> Option<i64>;
    fn ino_key(&self) -> Option<fs_types::FileKey>;
}
impl MetaExt for std::fs::Metadata {
    fn mtime_ns(&self) -> Option<i64> {
        use std::os::unix::fs::MetadataExt;
        Some(self.mtime() * 1_000_000_000 + self.mtime_nsec())
    }
    fn ino_key(&self) -> Option<fs_types::FileKey> {
        use std::os::unix::fs::MetadataExt;
        Some(fs_types::FileKey::new(self.dev(), self.ino()))
    }
}

/// Collect files under a rule's sources (deterministic order).
pub fn list_rule_files(
    backend: &dyn Backend,
    rule: &SortRule,
    now: SystemTime,
    cx: &OpCtx<'_>,
) -> Result<Vec<ListedFile>, FsError> {
    let mut out = Vec::new();
    // Excluded folders are pruned here (never entered); `matches` rejects a
    // file below one too, for listings that come from elsewhere.
    let cm = compile(&rule.matcher).ok();
    for src in &rule.sources {
        let root = BPath::parse_normalizing(src.path.as_bytes())?;
        let st = backend.stat(&root, false, cx)?;
        // D6: never follow a symlinked directory, and track visited
        // (dev, ino) so a bind-mount or link loop cannot multiply the walk.
        let mut seen: HashSet<(u64, u64)> = HashSet::new();
        if let Some(k) = st.key {
            seen.insert((k.a, k.b));
        }
        let mut stack = vec![(root.clone(), 0usize, String::new())];
        while let Some((dir, depth, rel)) = stack.pop() {
            cx.check()?;
            let mut entries = Vec::new();
            backend.list(&dir, cx, &mut |e| {
                entries.push(e);
                std::ops::ControlFlow::Continue(())
            })?;
            for e in entries {
                let child = dir.join(&e.name)?;
                let name = String::from_utf8_lossy(&e.name).into_owned();
                let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                match e.stat.kind {
                    fs_types::FileKind::Dir => {
                        if !src.recursive || depth + 1 >= src.max_depth as usize {
                            continue;
                        }
                        // The trash is never sorted again, whatever the rule.
                        if e.name == TRASH_DIR.as_bytes() {
                            continue;
                        }
                        if cm.as_ref().is_some_and(|c| c.excludes_dir(&child_rel)) {
                            continue;
                        }
                        if let Some(k) = e.stat.key {
                            if !seen.insert((k.a, k.b)) {
                                continue;
                            }
                        }
                        stack.push((child, depth + 1, child_rel));
                    }
                    fs_types::FileKind::File => {
                        // W6: hidden if any component below the source is a
                        // dot entry (.thumbnails, .trashed, …).
                        let hidden = child_rel
                            .split('/')
                            .any(|c| c.starts_with('.') && c.len() > 1);
                        out.push(ListedFile {
                            path: child.display_lossy(),
                            rel_path: child_rel,
                            size: e.stat.size,
                            mtime: e
                                .stat
                                .mtime_ns
                                .and_then(|ns| SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ns.max(0) as u64)))
                                .unwrap_or(now),
                            mtime_ns: e.stat.mtime_ns,
                            hidden,
                            key: e.stat.key,
                        });
                    }
                    // Symlinked files and specials are not sorted implicitly.
                    _ => {}
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Destination view backed by the real filesystem (used by `watch_rule`).
pub struct DiskDestView;

impl DestView for DiskDestView {
    fn exists(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }
}

/// A production sort-on-arrival wrapper: watches every source root, waits for
/// a file to settle, then plans and executes one run for it.  The returned
/// guard stops the watcher when dropped.
pub struct RuleWatcher {
    /// The stop flag; also cancels the start-up walk (seeding the young
    /// files), so a stop on a huge recursive source returns promptly.
    stop: CancelToken,
    /// Wakes the (otherwise untimed) wait so a stop is immediate.
    wake: std::sync::mpsc::Sender<WatchMsg>,
    join: Option<std::thread::JoinHandle<()>>,
    status: Arc<treewatch::SharedStatus>,
}

impl RuleWatcher {
    /// How many folders this rule watches, and whether some could not be
    /// watched (their arrivals then wait for the catch-up run).
    pub fn status(&self) -> WatchStatus {
        self.status.get()
    }
}

pub(crate) enum WatchMsg {
    /// A file changed: (absolute path, path below its source root).
    File(String, String),
    /// Events were lost: look at the whole tree once.
    Rescan,
    Wake,
}

impl Drop for RuleWatcher {
    fn drop(&mut self) {
        self.stop.cancel();
        let _ = self.wake.send(WatchMsg::Wake);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

pub fn watch_rule(
    engine: JobEngine,
    rule: SortRule,
    journal: PathBuf,
) -> Result<RuleWatcher, FsError> {
    watch_rule_opts(engine, rule, journal, None)
}

/// [`watch_rule`] with a trash root: a Delete rule then moves each arrived
/// file into `trash/<run id>/…` (see [`plan_to_trash`]) instead of removing
/// it, so History → Undo can restore it.  While no file is settling the
/// thread blocks without a timeout (no idle wake-ups).  A source with
/// "include subfolders" is watched down to every folder its walk would
/// enter, also folders made later (see the `treewatch` module: bounded by
/// [`WATCH_LIMIT`], excludes, the rule's own destination and trash never
/// watched).
pub fn watch_rule_opts(
    engine: JobEngine,
    rule: SortRule,
    journal: PathBuf,
    trash: Option<PathBuf>,
) -> Result<RuleWatcher, FsError> {
    let trashes = trash.map(|t| vec![t; rule.sources.len().max(1)]);
    watch_rule_trashes(engine, rule, journal, trashes)
}

/// [`watch_rule_opts`] with one trash root per source (`trashes[i]` for
/// `rule.sources[i]`, see [`trash_roots_for`]): each arrived file of a Delete
/// rule goes to `<its source's trash>/<run id>/…`.
pub fn watch_rule_trashes(
    engine: JobEngine,
    rule: SortRule,
    journal: PathBuf,
    trashes: Option<Vec<PathBuf>>,
) -> Result<RuleWatcher, FsError> {
    watch_rule_with(engine, rule, journal, trashes, WatchOpts::default())
}

/// Called with `(job id, run id)` each time an arrival watcher starts a run.
pub type OnRun = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Knobs of an arrival watcher beyond the rule itself.
#[derive(Clone)]
pub struct WatchOpts {
    /// Most folders watched ([`WATCH_LIMIT`]).
    pub limit: usize,
    /// Told about every run the watcher starts (the app's per-run
    /// notification waits for the job and reads the run from the journal).
    pub on_run: Option<OnRun>,
}

impl Default for WatchOpts {
    fn default() -> Self {
        WatchOpts { limit: WATCH_LIMIT, on_run: None }
    }
}

/// [`watch_rule_trashes`] with [`WatchOpts`].
pub fn watch_rule_with(
    engine: JobEngine,
    rule: SortRule,
    journal: PathBuf,
    trashes: Option<Vec<PathBuf>>,
    opts: WatchOpts,
) -> Result<RuleWatcher, FsError> {
    if let Some(ts) = &trashes {
        if ts.len() != rule.sources.len().max(1) {
            return Err(FsError::invalid_name("one trash folder per source is required"));
        }
    }
    let (tx, rx) = std::sync::mpsc::channel::<WatchMsg>();
    let mut skip: Vec<String> = Vec::new();
    if let Action::Move { dest } | Action::Copy { dest } = &rule.action {
        skip.push(normalize_rule_path(&dest.root));
    }
    for t in trashes.iter().flatten() {
        skip.push(normalize_rule_path(&t.to_string_lossy()));
    }
    let tree = treewatch::start(
        treewatch::TreeCfg {
            roots: rule
                .sources
                .iter()
                .map(|s| treewatch::RootCfg { path: s.path.clone(), recursive: s.recursive, max_depth: s.max_depth })
                .collect(),
            skip,
            matcher: compile(&rule.matcher).ok(),
            include_hidden: rule.matcher.include_hidden,
            limit: opts.limit.max(rule.sources.len()),
        },
        tx.clone(),
    )?;
    let status = Arc::clone(&tree.status);
    let already = rule.triggers.on_arrival.clone().unwrap_or(ArrivalCfg {
        quiet_ms: 2000,
        settle_checks: 2,
    });
    let quiet = Duration::from_millis(already.quiet_ms as u64);
    let settle = Duration::from_millis((already.quiet_ms / 2).max(50) as u64);
    // A burst: runs once the rule is quiet for 1.5 x the arrival quiet time
    // (3 s by default), or 15 x it (30 s) after its first file settled.
    let batch_quiet = Duration::from_millis(already.quiet_ms as u64 * 3 / 2);
    let batch_max = Duration::from_millis(already.quiet_ms as u64 * 15);
    let stop = CancelToken::new();
    let stop2 = stop.clone();
    let join = std::thread::Builder::new()
        .name("blazer-sort-watch".into())
        .spawn(move || {
            let _tree = tree;
            let mut tracker = ArrivalTracker::new(quiet, settle);
            tracker.empty_max = batch_max;
            // Each candidate's path below its source root (subfolders).
            let mut rels: HashMap<String, String> = HashMap::new();
            // NEW-7: content identity of the last sorted version.  A chmod
            // changes the watcher fingerprint but not size/mtime/key, so it
            // must not trigger another copy.
            let mut last: HashMap<String, LastIdent> = HashMap::new();
            let skip_identical = matches!(rule.conflict, ConflictPolicy::SkipIfIdentical);
            // Minimum age: a file that settles but is still too young waits
            // here until it comes of age — one timed wake-up for the earliest
            // such file, no polling.  Seeded from what already lies in the
            // sources, so a young file present at start is not left to the
            // next catch-up either.
            let cm = compile(&rule.matcher).ok();
            let mut pending: Vec<(SystemTime, ListedFile)> = Vec::new();
            if cm.as_ref().is_some_and(|c| c.min_age_ms.is_some()) {
                // The walk stops at the next folder once the watcher stops.
                let lb = fs_local::LocalBackend::new();
                if let Ok(list) = list_rule_files(&lb, &rule, SystemTime::now(), &OpCtx::new(&stop2)) {
                    let now = SystemTime::now();
                    for f in list {
                        if let Some(at) = cm.as_ref().and_then(|c| ripe_at(c, &facts_of(&f), now)) {
                            pending.push((at, f));
                        }
                    }
                }
            }
            // One run per BURST of arrivals (item 3, 2026-12-16): a file
            // that settled joins `batch`; the batch runs as ONE run (one job,
            // one journal entry) once the rule has been quiet for
            // `batch_quiet` (no event since, nothing still settling) or its
            // first file has waited `batch_max`; never while this rule's
            // previous run is still going.  Before it runs, each file must
            // still have the size and mtime it settled with, else it goes
            // back to settling (still being written).
            let mut batch: Vec<ListedFile> = Vec::new();
            let mut batch_since: Option<Instant> = None;
            let mut last_activity = Instant::now();
            let mut running: Option<u64> = None;
            // A settled file: into the batch, or (too young) into `pending`.
            let admit = |f: ListedFile, batch: &mut Vec<ListedFile>, pending: &mut Vec<(SystemTime, ListedFile)>| {
                if let Some(at) = cm.as_ref().and_then(|c| ripe_at(c, &facts_of(&f), SystemTime::now())) {
                    pending.retain(|(_, p)| p.path != f.path);
                    pending.push((at, f));
                    return;
                }
                batch.retain(|b| b.path != f.path);
                batch.push(f);
            };
            // Plans and starts one run of the batch: its job id, or (S2:
            // another run of this rule is going) that run's job and the
            // files, which wait for it and then run once.
            let flush = |batch: Vec<ListedFile>,
                         tracker: &mut ArrivalTracker,
                         rels: &mut HashMap<String, String>,
                         last: &mut HashMap<String, LastIdent>|
             -> Result<Option<u64>, (u64, Vec<ListedFile>)> {
                if let Some(other) = active_run(&engine, &journal, rule.id) {
                    return Err((other, batch));
                }
                let mut ready = Vec::with_capacity(batch.len());
                for f in batch {
                    match std::fs::symlink_metadata(&f.path) {
                        Ok(m) if m.is_file() && m.len() == f.size && m.mtime_ns() == f.mtime_ns => ready.push(f),
                        Ok(m) if m.is_file() => {
                            if tracker.on_change(&f.path, SystemTime::now()) {
                                rels.insert(f.path.clone(), f.rel_path.clone());
                            }
                        }
                        _ => {}
                    }
                }
                let listing = drop_undone(ready, &undone_files(&journal));
                if listing.is_empty() {
                    return Ok(None);
                }
                let now = SystemTime::now();
                // R19-5: ids come from the journal's one allocator, so two
                // rules (or a manual run) sharing a journal never reuse an id
                // and undo never crosses rules.
                let run_id = allocate_run_id(&journal);
                let planned = match (&rule.action, &trashes) {
                    (Action::Delete, Some(ts)) => plan_to_trashes(
                        &rule,
                        &listing,
                        &DiskDestView,
                        now,
                        &ts.iter().map(|t| t.join(run_id.to_string()).to_string_lossy().into_owned()).collect::<Vec<_>>(),
                    ),
                    _ => plan(&rule, &listing, &DiskDestView, now),
                };
                let Ok(p) = planned else { return Ok(None) };
                // Nothing to do (all skipped, nothing matching): no run.
                if !p.items.iter().any(|i| !matches!(i.conflict, ConflictOutcome::Skip(_))) {
                    return Ok(None);
                }
                let job = match execute(&engine, &rule, &p, &journal, run_id) {
                    Ok(job) => job,
                    Err(e) if is_busy(&e) => {
                        let other = active_run(&engine, &journal, rule.id).unwrap_or(0);
                        return Err((other, listing));
                    }
                    Err(_) => return Ok(None),
                };
                if let Some(hook) = &opts.on_run {
                    hook(job, run_id);
                }
                for f in &listing {
                    last.insert(
                        f.path.clone(),
                        (
                            f.size,
                            f.mtime_ns,
                            f.key.map(|k| (k.a, k.b)),
                            if skip_identical { file_hash(&f.path) } else { None },
                        ),
                    );
                }
                Ok(Some(job))
            };
            while !stop2.is_cancelled() {
                // Idle: sleep until an event (or the stop's wake).  Only a
                // file that is settling, a batch waiting for quiet, or a run
                // still going needs a timed wait; a young file waits until
                // the earliest one comes of age.
                let mut wait: Option<Duration> = pending
                    .iter()
                    .map(|(at, _)| at.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO))
                    .min();
                let mut cap = |w: Duration| wait = Some(wait.map_or(w, |x| x.min(w)));
                if !tracker.is_idle() {
                    cap(Duration::from_millis(150));
                }
                if let Some(at) = tracker.next_wake() {
                    cap(at.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO));
                }
                if let Some(since) = batch_since {
                    let quiet_left = batch_quiet.saturating_sub(last_activity.elapsed());
                    let max_left = batch_max.saturating_sub(since.elapsed());
                    cap(quiet_left.min(max_left).max(Duration::from_millis(20)));
                }
                if running.is_some() {
                    cap(Duration::from_millis(250));
                }
                // The app's context (and its engine) is gone: this watcher
                // has nothing to run with; end quietly instead of failing a
                // run per arrival.
                if engine.is_shut_down() {
                    break;
                }
                let got = match wait {
                    None => rx.recv().map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected),
                    Some(w) => rx.recv_timeout(w),
                };
                match got {
                    Ok(WatchMsg::Wake) => continue,
                    Ok(WatchMsg::Rescan) => {
                        // Events were lost: every file of the tree is a
                        // candidate once (as a catch-up would sort it).
                        let lb = fs_local::LocalBackend::new();
                        if let Ok(list) = list_rule_files(&lb, &rule, SystemTime::now(), &OpCtx::new(&stop2)) {
                            let now = SystemTime::now();
                            for f in list {
                                if tracker.on_change(&f.path, now) {
                                    rels.insert(f.path, f.rel_path);
                                }
                            }
                        }
                        last_activity = Instant::now();
                    }
                    Ok(WatchMsg::File(path, rel)) => {
                        let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
                        if !m.is_file() {
                            continue;
                        }
                        let (size, mtime_ns) = (m.len(), m.mtime_ns());
                        let ident = (size, mtime_ns, m.ino_key().map(|k| (k.a, k.b)), None);
                        if last.get(&path) == Some(&ident) {
                            // Only mode/ctime changed: no new content.
                            continue;
                        }
                        if skip_identical {
                            if let Some((s, m, _, prev)) = last.get(&path) {
                                if *s == size && *m == mtime_ns {
                                    if let (Some(a), Some(b)) = (file_hash(&path), *prev) {
                                        if a == b {
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                        // Written to again: out of the batch, settle anew.
                        batch.retain(|b| b.path != path);
                        if tracker.on_change(&path, SystemTime::now()) {
                            rels.insert(path, rel);
                        }
                        last_activity = Instant::now();
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
                // Young files whose time has come: stat again, into the batch.
                let now = SystemTime::now();
                let (due, rest): (Vec<_>, Vec<_>) = pending.drain(..).partition(|(at, _)| *at <= now);
                pending = rest;
                for (_, f) in due {
                    let Ok(m) = std::fs::symlink_metadata(&f.path) else { continue };
                    if !m.is_file() {
                        continue;
                    }
                    let fresh = ListedFile {
                        size: m.len(),
                        mtime: m
                            .mtime_ns()
                            .and_then(|ns| SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ns.max(0) as u64)))
                            .unwrap_or(now),
                        mtime_ns: m.mtime_ns(),
                        key: m.ino_key(),
                        ..f
                    };
                    admit(fresh, &mut batch, &mut pending);
                }
                // Settling: two equal stats `settle` apart after `quiet`
                // without events (the tracker); no sleeping here, a burst
                // of files settles side by side.
                for path in tracker.due(SystemTime::now()) {
                    // Gone (a temporary file) or not a file: stop waiting for
                    // it, or the watcher would keep its short timed wait.
                    let meta = match std::fs::metadata(&path) {
                        Ok(m) if m.is_file() => m,
                        _ => {
                            tracker.forget(&path);
                            rels.remove(&path);
                            continue;
                        }
                    };
                    if !tracker.confirm(&path, SystemTime::now(), meta.len(), meta.mtime_ns(), meta.ino_key()) {
                        continue;
                    }
                    let name = path.rsplit('/').next().unwrap_or_default().to_string();
                    let rel = rels.remove(&path).unwrap_or_else(|| name.clone());
                    // W6: hidden if any component below the source is a dot entry.
                    let hidden = rel.split('/').any(|c| c.starts_with('.') && c.len() > 1);
                    let mtime = meta
                        .mtime_ns()
                        .and_then(|ns| SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ns.max(0) as u64)))
                        .unwrap_or_else(SystemTime::now);
                    let f = ListedFile {
                        path: path.clone(),
                        rel_path: rel,
                        size: meta.len(),
                        mtime,
                        mtime_ns: meta.mtime_ns(),
                        hidden,
                        key: meta.ino_key(),
                    };
                    admit(f, &mut batch, &mut pending);
                }
                if batch.is_empty() {
                    batch_since = None;
                } else if batch_since.is_none() {
                    batch_since = Some(Instant::now());
                }
                if let Some(job) = running {
                    if !matches!(engine.state(job), Some(s) if !job_finished(s)) {
                        running = None;
                    }
                }
                if let (Some(since), None) = (batch_since, running) {
                    let quiet = last_activity.elapsed() >= batch_quiet && tracker.is_idle();
                    if quiet || since.elapsed() >= batch_max {
                        let b = std::mem::take(&mut batch);
                        batch_since = None;
                        running = match flush(b, &mut tracker, &mut rels, &mut last) {
                            Ok(job) => job,
                            Err((other, back)) => {
                                // re-queued: runs once that run has ended
                                for f in back {
                                    admit(f, &mut batch, &mut pending);
                                }
                                batch_since = Some(Instant::now());
                                Some(other).filter(|j| *j > 0)
                            }
                        };
                    }
                }
            }
        })
        .map_err(|e| FsError::with_message(fs_types::FsErrorKind::Internal, e.to_string()))?;
    Ok(RuleWatcher { stop, wake: tx, join: Some(join), status })
}

type LastIdent = (u64, Option<i64>, Option<(u64, u64)>, Option<[u8; 32]>);

/// A job state that will not change any more.
fn job_finished(state: u8) -> bool {
    use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
    matches!(state, STATE_DONE | STATE_FAILED | STATE_CANCELLED)
}

fn file_hash(path: &str) -> Option<[u8; 32]> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(*h.finalize().as_bytes())
}

/// Build a registry with the local backend (convenience for callers/tests).
pub fn local_registry() -> Registry {
    let reg = Registry::new();
    reg.register(
        RootSpec::Local,
        Arc::new(fs_local::LocalBackend::new()),
    );
    reg
}

#[cfg(test)]
mod writer_tests {
    use super::*;

    /// A writer opened before a prune (a run still in progress) appends to
    /// the new journal file, not to the unlinked old one.
    #[test]
    fn a_writer_follows_the_journal_across_a_prune() {
        let t = std::env::temp_dir().join(format!("fs-sort-reattach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let journal = t.join("j.jsonl");
        let old = SystemTime::now() - Duration::from_secs(200 * 86400);
        let old_id = old.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64;
        let header = |id| JournalLine::Start(RunHeader {
            run_id: id,
            rule_id: 1,
            rule_name: "r".into(),
            dest_roots: vec![],
            created_dirs: vec![],
        });
        std::fs::write(&journal, serde_json::to_string(&header(old_id)).unwrap() + "\n").unwrap();
        let file = OpenOptions::new().create(true).read(true).append(true).open(&journal).unwrap();
        let w = JournalWriter { file: Mutex::new(file), line_lock: journal_lock(&journal), path: journal.clone() };
        assert_eq!(prune_journal(&journal, SystemTime::now(), JOURNAL_MAX_AGE).unwrap(), 1);
        ensure_newline(&w).unwrap();
        write_line(&w, &header(old_id + 400 * 86_400_000)).unwrap();
        let runs = journal_runs(&journal).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, old_id + 400 * 86_400_000);
        let _ = std::fs::remove_dir_all(&t);
    }
}
