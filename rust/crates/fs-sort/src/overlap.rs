//! Overlap warnings between rules (warn, never block).
//!
//! Two questions, each answered conservatively — plain cases exactly, "may"
//! when the test cannot be sure, never "no" when a file could be taken by
//! both:
//!
//! 1. **Same files**: can another enabled rule take a file this rule takes?
//!    Their source trees must share a folder both list (same folder, or one
//!    inside the other's recursive source) AND their filters must be able
//!    to accept one file (extensions / types, size and age ranges, literal
//!    parts of name wildcards).  Regex names, exclude patterns and depth
//!    limits are not reasoned about: they only turn "will" into "may".
//! 2. **Ping-pong**: does a rule's destination lie where another rule that
//!    runs by itself (on arrival or on a schedule) takes files from — and
//!    can that rule take what this one puts there?  Then each file this
//!    rule sorts is sorted again by the other (and back, if the other's
//!    destination is this rule's source).

use serde::Serialize;

use crate::{canon_folder, extension_of, glob_match, is_under, kind_of, Action, ExtSet, Kind, Matcher, NamePattern, SortRule};

/// One warning about `rule_id`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Overlap {
    pub rule_id: u64,
    pub rule_name: String,
    /// `same_files`: both rules can take one file; `feeds`: this rule's
    /// destination is in the other's source; `fed_by`: the other's
    /// destination is in this rule's source.
    pub kind: String,
    /// True when the overlap is certain (no wildcard, regex or exclude was
    /// guessed at); false = "may".
    pub certain: bool,
    /// Why, in words.
    pub why: String,
}

/// A folder area: one folder, or a folder and everything below it.
struct Area {
    path: String,
    tree: bool,
}

fn meet(a: &Area, b: &Area) -> bool {
    a.path == b.path || (a.tree && is_under(&b.path, &a.path)) || (b.tree && is_under(&a.path, &b.path))
}

fn canon(p: &str) -> String {
    canon_folder(p).path
}

fn source_areas(r: &SortRule) -> Vec<Area> {
    r.sources.iter().map(|s| Area { path: canon(&s.path), tree: s.recursive }).collect()
}

/// Where a Move/Copy rule puts files: the destination root itself when it
/// keeps them flat, else the root and folders below it.
fn landing_area(r: &SortRule) -> Option<Area> {
    match &r.action {
        Action::Move { dest } | Action::Copy { dest } => Some(Area {
            path: canon(&dest.root),
            tree: !dest.template.trim().is_empty() || dest.mirror_source_subdirs,
        }),
        Action::Delete => None,
    }
}

fn runs_by_itself(r: &SortRule) -> bool {
    r.triggers.on_arrival.is_some() || r.triggers.schedule.is_some()
}

/// What a matcher's type filter lets through.
enum Types {
    Any,
    NoExt,
    Exts(Vec<String>),
    Kinds(Vec<Kind>),
}

fn types_of(m: &Matcher) -> Types {
    match &m.extensions {
        ExtSet::NoExt => {
            if m.kinds.is_empty() || m.kinds.contains(&Kind::Other) {
                Types::NoExt
            } else {
                Types::Exts(Vec::new()) // nothing passes both
            }
        }
        ExtSet::Set(set) => Types::Exts(
            set.iter()
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| m.kinds.is_empty() || m.kinds.contains(&kind_of(Some(e.as_str()))))
                .collect(),
        ),
        ExtSet::Any if m.kinds.is_empty() => Types::Any,
        ExtSet::Any => Types::Kinds(m.kinds.iter().cloned().collect()),
    }
}

/// Can one file pass both type filters?  Exact.
fn types_meet(a: &Types, b: &Types) -> bool {
    use Types::*;
    match (a, b) {
        (Exts(x), _) | (_, Exts(x)) if x.is_empty() => false,
        (Any, _) | (_, Any) => true,
        (NoExt, NoExt) => true,
        (NoExt, Exts(_)) | (Exts(_), NoExt) => false,
        (NoExt, Kinds(k)) | (Kinds(k), NoExt) => k.contains(&Kind::Other),
        (Exts(x), Exts(y)) => x.iter().any(|e| y.contains(e)),
        (Exts(x), Kinds(k)) | (Kinds(k), Exts(x)) => x.iter().any(|e| k.contains(&kind_of(Some(e.as_str())))),
        (Kinds(x), Kinds(y)) => x.iter().any(|k| y.contains(k)),
    }
}

fn ranges_meet(a: (Option<u64>, Option<u64>), b: (Option<u64>, Option<u64>)) -> bool {
    let lo = a.0.unwrap_or(0).max(b.0.unwrap_or(0));
    let hi = a.1.unwrap_or(u64::MAX).min(b.1.unwrap_or(u64::MAX));
    lo <= hi
}

/// The literal text before the first and after the last wildcard.
fn glob_ends(g: &str) -> (String, String, bool) {
    let g = g.to_lowercase();
    let wild = |c: char| c == '*' || c == '?';
    if !g.contains(wild) {
        return (g.clone(), g, false);
    }
    let pre: String = g.chars().take_while(|c| !wild(*c)).collect();
    let mut suf: Vec<char> = g.chars().rev().take_while(|c| !wild(*c)).collect();
    suf.reverse();
    (pre, suf.into_iter().collect(), true)
}

/// Can one name match both globs?  Sound (false only when impossible):
/// literal globs compare exactly; otherwise the literal starts and ends must
/// be compatible.
fn globs_may_meet(a: &str, b: &str) -> bool {
    let (pa, sa, wa) = glob_ends(a);
    let (pb, sb, wb) = glob_ends(b);
    match (wa, wb) {
        (false, false) => pa == pb,
        (false, true) => glob_match(&pa, &b.to_lowercase()),
        (true, false) => glob_match(&pb, &a.to_lowercase()),
        (true, true) => (pa.starts_with(&pb) || pb.starts_with(&pa)) && (sa.ends_with(&sb) || sb.ends_with(&sa)),
    }
}

/// A glob whose literal end fixes the extension (`*.jpg`, `IMG_*.HEIC`): it.
fn glob_ext(g: &str) -> Option<Option<String>> {
    let (_, suf, wild) = glob_ends(g);
    if !wild {
        return Some(extension_of(&suf));
    }
    let dot = suf.rfind('.')?;
    let ext = &suf[dot + 1..];
    (!ext.is_empty()).then(|| Some(ext.to_string()))
}

/// The globs of a name filter; None = no name filter; Err = a regex (unknown).
fn name_globs(m: &Matcher) -> Result<Option<Vec<String>>, ()> {
    match &m.name {
        None => Ok(None),
        Some(NamePattern::Globs(g)) => Ok(Some(g.clone())),
        Some(_) => Err(()),
    }
}

fn ext_passes(t: &Types, ext: &Option<String>) -> bool {
    match (t, ext) {
        (Types::Any, _) => true,
        (Types::NoExt, e) => e.is_none(),
        (Types::Exts(x), Some(e)) => x.contains(e),
        (Types::Exts(_), None) => false,
        (Types::Kinds(k), e) => k.contains(&kind_of(e.as_deref())),
    }
}

/// Can one file pass both matchers?  `(may, certain)`: may = false only
/// when impossible; certain = no name pattern or exclude was guessed at.
pub(crate) fn matchers_meet(a: &Matcher, b: &Matcher) -> (bool, bool) {
    let (ta, tb) = (types_of(a), types_of(b));
    if !types_meet(&ta, &tb) {
        return (false, true);
    }
    if !ranges_meet((a.min_size, a.max_size), (b.min_size, b.max_size)) {
        return (false, true);
    }
    let days = |m: &Matcher| (m.min_age_days.map(u64::from), m.max_age_days.map(u64::from));
    if !ranges_meet(days(a), days(b)) {
        return (false, true);
    }
    let mut certain = true;
    match (name_globs(a), name_globs(b)) {
        (Ok(Some(ga)), Ok(Some(gb))) => {
            certain = false;
            if !ga.iter().any(|x| gb.iter().any(|y| globs_may_meet(x, y))) {
                return (false, true);
            }
        }
        (Ok(Some(g)), Ok(None)) | (Ok(None), Ok(Some(g))) => {
            certain = false;
            let other = if a.name.is_some() { &tb } else { &ta };
            // every glob fixes an extension the other rule refuses: disjoint
            if g.iter().all(|x| glob_ext(x).is_some_and(|e| !ext_passes(other, &e))) {
                return (false, true);
            }
        }
        (Ok(None), Ok(None)) => {}
        _ => certain = false,
    }
    let guessed = |m: &Matcher| !m.exclude.is_empty() || !m.exclude_dirs.is_empty() || m.include_hidden;
    if guessed(a) || guessed(b) {
        certain = false;
    }
    (true, certain)
}

fn short(p: &str) -> String {
    p.strip_prefix("/storage/emulated/0").map(|r| format!("sdcard{r}")).unwrap_or_else(|| p.to_string())
}

/// Every warning for saving `rule` next to `others` (the caller passes the
/// other ENABLED rules; one with `rule`'s id is ignored).
pub fn overlaps(rule: &SortRule, others: &[SortRule]) -> Vec<Overlap> {
    let mut out = Vec::new();
    let mine = source_areas(rule);
    let land = landing_area(rule);
    for o in others {
        if o.id == rule.id || !o.enabled {
            continue;
        }
        let theirs = source_areas(o);
        let (may, certain) = matchers_meet(&rule.matcher, &o.matcher);
        if may {
            if let Some((a, b)) = mine.iter().find_map(|a| theirs.iter().find(|b| meet(a, b)).map(|b| (a, b))) {
                let same_tree = a.path == b.path && a.tree == b.tree;
                let place = if a.path == b.path {
                    format!("both take files from {}", short(&a.path))
                } else {
                    format!("{} and {} overlap", short(&a.path), short(&b.path))
                };
                let what = if certain { "and both accept the same kind of file" } else { "and their filters may accept the same file" };
                out.push(Overlap {
                    rule_id: o.id,
                    rule_name: o.name.clone(),
                    kind: "same_files".into(),
                    certain: certain && same_tree,
                    why: format!("{place} {what}; whichever runs first takes it"),
                });
            }
        }
        // Ping-pong: what one rule puts down, the other picks up by itself.
        if runs_by_itself(o) && may {
            if let Some(l) = &land {
                if let Some(b) = theirs.iter().find(|b| meet(l, b)) {
                    out.push(Overlap {
                        rule_id: o.id,
                        rule_name: o.name.clone(),
                        kind: "feeds".into(),
                        certain: false,
                        why: format!(
                            "this rule puts files into {}, where \"{}\" takes files from{} by itself",
                            short(&l.path),
                            o.name,
                            if b.path == l.path { String::new() } else { format!(" ({})", short(&b.path)) }
                        ),
                    });
                }
            }
        }
        if runs_by_itself(rule) && may {
            if let Some(l) = landing_area(o) {
                if let Some(a) = mine.iter().find(|a| meet(&l, a)) {
                    out.push(Overlap {
                        rule_id: o.id,
                        rule_name: o.name.clone(),
                        kind: "fed_by".into(),
                        certain: false,
                        why: format!(
                            "\"{}\" puts files into {}, where this rule takes files from by itself",
                            o.name,
                            short(&a.path)
                        ),
                    });
                }
            }
        }
    }
    out
}
