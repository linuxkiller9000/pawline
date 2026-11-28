//! Change journal with write-ahead intent records, so a crash or a failed
//! write cannot leave an untracked change.
//!
//! Lines, in `<root>/.local/share/pawline/journal.jsonl`:
//!   {"intent":{id,kind,a,b}}   written BEFORE the change (fails => no change)
//!   {"commit":id,"meta":..}    written after the change succeeded
//!   {"abort":id}               written when the change failed or recovery
//!                              found it never happened
//!   {"undo_of":id}             written after an undo succeeded
//! An intent with no commit/abort is "pending": startup recovery inspects the
//! disk and settles it. Pending entries are never offered for undo.
//! Paths are relative to the root. The journal is a UX aid; undo re-validates
//! everything when it runs, beneath the root handle.

use serde_json::{json, Value};

pub const STORE: &str = ".local/share/pawline";
pub const JOURNAL: &str = ".local/share/pawline/journal.jsonl";
pub const TRASH: &str = ".local/share/pawline/trash";
pub const WALLPAPERS: &str = ".local/share/pawline/wallpapers";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    /// create_dir, create_file, rename, move, copy, delete, wallpaper, wallpaper_base
    pub kind: String,
    /// Where the item is/was (relative to the root).
    pub a: String,
    /// Rename/move: the new location. Delete: its place in the trash.
    /// Wallpaper: the previous wallpaper copy.
    pub b: Option<String>,
    /// Fingerprint taken at commit time (create_file: "mtime_ns:ino").
    pub meta: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Committed,
    Aborted,
    Undone,
}

impl Entry {
    pub fn intent_line(&self) -> String {
        json!({"intent": {"id": self.id, "kind": self.kind, "a": self.a, "b": self.b}}).to_string()
    }

    pub fn describe_undo(&self) -> String {
        match self.kind.as_str() {
            "create_dir" => format!("Undo: remove the empty folder ~/{}", self.a),
            "create_file" => format!("Undo: remove the file ~/{} (only if still untouched and empty)", self.a),
            "rename" | "move" => format!(
                "Undo: put ~/{} back at ~/{}",
                self.b.clone().unwrap_or_default(),
                self.a
            ),
            "copy" => format!("Undo: move the copy ~/{} into the Pawline trash", self.a),
            "wallpaper" => match &self.b {
                Some(_) => "Undo: put the previous wallpaper back".to_string(),
                None => "Undo: the previous wallpaper is unknown, so this cannot be reverted".to_string(),
            },
            "delete" => format!("Undo: restore ~/{} from the Pawline trash", self.a),
            k => format!("Undo: {k}"),
        }
    }
}

pub fn commit_line(id: u64, meta: Option<&str>) -> String {
    json!({"commit": id, "meta": meta}).to_string()
}
pub fn abort_line(id: u64) -> String {
    json!({"abort": id}).to_string()
}
pub fn undone_line(id: u64) -> String {
    json!({"undo_of": id}).to_string()
}

/// Fold the log into entries with their final status, in intent order.
pub fn fold(text: &str) -> Vec<(Entry, Status)> {
    let mut out: Vec<(Entry, Status)> = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(i) = v.get("intent") {
            if let (Some(id), Some(kind), Some(a)) = (
                i.get("id").and_then(|x| x.as_u64()),
                i.get("kind").and_then(|x| x.as_str()),
                i.get("a").and_then(|x| x.as_str()),
            ) {
                out.push((
                    Entry {
                        id,
                        kind: kind.into(),
                        a: a.into(),
                        b: i.get("b").and_then(|x| x.as_str()).map(String::from),
                        meta: None,
                    },
                    Status::Pending,
                ));
            }
        } else if let Some(id) = v.get("commit").and_then(|x| x.as_u64()) {
            if let Some(e) = out.iter_mut().find(|(e, _)| e.id == id) {
                e.1 = Status::Committed;
                e.0.meta = v.get("meta").and_then(|x| x.as_str()).map(String::from);
            }
        } else if let Some(id) = v.get("abort").and_then(|x| x.as_u64()) {
            if let Some(e) = out.iter_mut().find(|(e, s)| e.id == id && *s == Status::Pending) {
                e.1 = Status::Aborted;
            }
        } else if let Some(id) = v.get("undo_of").and_then(|x| x.as_u64()) {
            if let Some(e) = out.iter_mut().find(|(e, _)| e.id == id) {
                e.1 = Status::Undone;
            }
        }
    }
    out
}

fn undoable(kind: &str) -> bool {
    !kind.ends_with("_base")
}

/// The most recent committed, not-undone, user-visible change.
pub fn last_open(text: &str) -> Option<Entry> {
    fold(text)
        .into_iter()
        .rev()
        .find(|(e, s)| *s == Status::Committed && undoable(&e.kind))
        .map(|(e, _)| e)
}

/// The most recent committed, not-undone entry of one kind.
pub fn last_open_of(text: &str, kind: &str) -> Option<Entry> {
    fold(text)
        .into_iter()
        .rev()
        .find(|(e, s)| *s == Status::Committed && e.kind == kind)
        .map(|(e, _)| e)
}

/// The newest committed (or undone) user-visible changes, newest first, at most `n`.
pub fn recent(text: &str, n: usize) -> Vec<(Entry, Status)> {
    let mut v: Vec<(Entry, Status)> = fold(text)
        .into_iter()
        .filter(|(e, s)| matches!(s, Status::Committed | Status::Undone) && undoable(&e.kind))
        .collect();
    v.reverse();
    v.truncate(n);
    v
}

/// What the disk says about a journal entry right now, using the same checks as the outcome
/// verifier. `None` when the entry has nothing local to read back (a wallpaper, for example).
pub fn disk_check(root: &std::path::Path, e: &Entry) -> Option<crate::verify::Verdict> {
    use crate::plan::Operation;
    let at = |p: &str| root.join(p);
    let op = match e.kind.as_str() {
        "create_dir" => Operation::CreateDir { path: at(&e.a) },
        "create_file" => Operation::CreateFile { path: at(&e.a) },
        "delete" => Operation::Delete { path: at(&e.a) },
        "rename" | "move" => Operation::Move { from: at(&e.a), to: at(e.b.as_deref()?) },
        "copy" => Operation::Copy { from: at(&e.a), to: at(&e.a) },
        _ => return None,
    };
    Some(crate::verify::verify(&op))
}

/// Plain words for one journal entry, without its status.
fn what_it_was(e: &Entry) -> String {
    match e.kind.as_str() {
        "create_dir" => format!("Created folder ~/{}", e.a),
        "create_file" => format!("Created file ~/{}", e.a),
        "delete" => format!("Deleted ~/{} (a copy is kept in the Pawline trash)", e.a),
        "rename" => format!("Renamed ~/{} to ~/{}", e.a, e.b.clone().unwrap_or_default()),
        "move" => format!("Moved ~/{} to ~/{}", e.a, e.b.clone().unwrap_or_default()),
        "copy" => format!("Copied to ~/{}", e.a),
        "wallpaper" => "Changed the wallpaper".to_string(),
        k => format!("Changed something ({k})"),
    }
}

/// The answer to "did that work?" / "what did you just do?": what the journal recorded, newest
/// first, and what the disk says about each one now. Read-only: it never changes or undoes anything.
pub fn render_recent(root: &std::path::Path, text: &str, n: usize) -> String {
    let items = recent(text, n);
    if items.is_empty() {
        return "I have not changed any files, so there is nothing to check. Nothing was sent or changed.".to_string();
    }
    let mut out = format!("The last {} file change{} I made, newest first:\n", items.len(), if items.len() == 1 { "" } else { "s" });
    for (i, (e, st)) in items.iter().enumerate() {
        let status = match st {
            Status::Undone => ", and it is already undone.".to_string(),
            _ => match disk_check(root, e) {
                Some(crate::verify::Verdict::Confirmed(ev)) => format!(", and the disk agrees now: {ev}."),
                Some(crate::verify::Verdict::NotConfirmed { evidence, .. }) => format!(", but the disk does not agree: {evidence}."),
                _ => ", recorded in the undo journal.".to_string(),
            },
        };
        out.push_str(&format!("{}. {}{}\n", i + 1, what_it_was(e), status));
    }
    out.push_str("This only reads: nothing was changed by the check.");
    if items.iter().any(|(_, s)| *s == Status::Committed) {
        out.push_str(" Say \"undo all\" to put the newest one back.");
    }
    out
}

pub fn pending(text: &str) -> Vec<Entry> {
    fold(text)
        .into_iter()
        .filter(|(_, s)| *s == Status::Pending)
        .map(|(e, _)| e)
        .collect()
}

pub fn next_id(text: &str) -> u64 {
    fold(text).iter().map(|(e, _)| e.id).max().map_or(1, |m| m + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(id: u64, kind: &str, a: &str) -> Entry {
        Entry { id, kind: kind.into(), a: a.into(), b: None, meta: None }
    }
    #[test]
    fn pending_is_not_undoable_and_commit_makes_it_so() {
        let mut t = format!("{}\n", e(1, "create_dir", "x").intent_line());
        assert_eq!(last_open(&t), None);
        assert_eq!(pending(&t).len(), 1);
        t += &format!("{}\n", commit_line(1, Some("m")));
        assert_eq!(last_open(&t).unwrap().meta.as_deref(), Some("m"));
        t += &format!("{}\n{}\n", e(2, "delete", "y").intent_line(), abort_line(2));
        assert_eq!(last_open(&t).unwrap().id, 1);
        t += &format!("{}\n", undone_line(1));
        assert_eq!(last_open(&t), None);
        assert_eq!(next_id(&t), 3);
        assert!(pending(&t).is_empty());
    }
    #[test]
    fn baseline_entries_are_not_offered_for_undo_but_are_found_by_kind() {
        let t = format!("{}\n{}\n", e(1, "wallpaper_base", "w").intent_line(), commit_line(1, None));
        assert_eq!(last_open(&t), None);
        assert!(last_open_of(&t, "wallpaper_base").is_some());
    }
    #[test]
    fn garbage_lines_are_skipped() {
        assert_eq!(last_open("not json\n{\"x\":1}\n"), None);
    }
}

#[cfg(test)]
mod recent_tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pawline-recent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn e(id: u64, kind: &str, a: &str, b: Option<&str>) -> Entry {
        Entry { id, kind: kind.into(), a: a.into(), b: b.map(String::from), meta: None }
    }

    #[test]
    fn an_empty_journal_says_there_is_nothing_to_check() {
        let d = tmp("empty");
        let r = render_recent(&d, "", 5);
        assert!(r.contains("nothing to check"), "{r}");
        assert!(r.contains("Nothing was sent or changed"), "{r}");
    }

    #[test]
    fn the_newest_change_comes_first_and_the_disk_is_read_back() {
        let d = tmp("order");
        std::fs::create_dir_all(d.join("reports")).unwrap();
        let mut lines = vec![
            e(1, "create_dir", "reports", None).intent_line(),
            commit_line(1, None),
            // committed, then the file went away behind Pawline's back
            e(2, "create_file", "gone.txt", None).intent_line(),
            commit_line(2, None),
            e(3, "delete", "old.txt", Some("trash/old.txt")).intent_line(),
            commit_line(3, None),
            undone_line(3),
        ];
        lines.push(abort_line(99)); // an abort with no intent is ignored
        let text = lines.join("\n");
        let r = render_recent(&d, &text, 5);
        let rows: Vec<&str> = r.lines().skip(1).collect();
        assert!(rows[0].contains("Deleted ~/old.txt") && rows[0].contains("already undone"), "{}", rows[0]);
        assert!(rows[1].contains("Created file ~/gone.txt") && rows[1].contains("disk does not agree"), "{}", rows[1]);
        assert!(rows[2].contains("Created folder ~/reports") && rows[2].contains("disk agrees"), "{}", rows[2]);
        assert!(r.contains("This only reads"), "{r}");
        assert!(r.contains("undo all"), "{r}");
    }

    #[test]
    fn the_limit_keeps_the_newest_and_aborted_steps_never_show() {
        let d = tmp("limit");
        let mut lines = vec![];
        for i in 1..=6u64 {
            lines.push(e(i, "create_dir", &format!("f{i}"), None).intent_line());
            if i == 4 {
                lines.push(abort_line(i)); // aborted: never listed
            } else {
                lines.push(commit_line(i, None));
            }
        }
        let text = lines.join("\n");
        let r = render_recent(&d, &text, 2);
        assert!(r.contains("The last 2 file changes"), "{r}");
        assert!(r.contains("~/f6") && r.contains("~/f5"), "{r}");
        assert!(!r.contains("~/f4"), "{r}");
        assert!(!r.contains("~/f1"), "{r}");
    }

    #[test]
    fn a_wallpaper_change_has_nothing_to_read_back_and_says_so() {
        let d = tmp("wallpaper");
        let text = [e(1, "wallpaper", "img.png", Some("prev.png")).intent_line(), commit_line(1, None)].join("\n");
        let r = render_recent(&d, &text, 3);
        assert!(r.contains("Changed the wallpaper"), "{r}");
        assert!(r.contains("recorded in the undo journal"), "{r}");
        assert!(!r.contains("disk agrees"), "{r}");
    }
}
