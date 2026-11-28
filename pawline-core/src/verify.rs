//! Outcome verification: read the disk back after an action instead of trusting the plan's own report.
//!
//! Ported design (not verbatim code) from JARVIS desktop, `src/jarvis/outcome_verify.py`
//! (https://github.com/ankitjha67/JARVIS, MIT per that repository's README; there is no LICENSE
//! file in the repository as of 2026-11-28). Their version verifies a tool call after it runs and
//! returns verified / confidence / evidence. This is the same idea cut down to what Pawline can
//! actually read back on its own machine: the local filesystem. No model, no network, and a failed
//! check never undoes anything by itself.
//!
//! Only local file changes are checkable. An online answer, a search, an app launch or an undo
//! journal entry has no local state this module can read, so it says `NotCheckable` rather than
//! claiming either way.

use crate::plan::Operation;
use std::path::Path;

/// What reading the disk back says about one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The disk shows what the operation claimed.
    Confirmed(String),
    /// The disk disagrees with the claim. `claimed` is the operation's own description.
    NotConfirmed { claimed: String, evidence: String },
    /// Nothing local to read back (an online answer, a search, a launch, an undo).
    NotCheckable,
}

/// Does anything exist at this path? An error other than "not found" is reported, not folded into
/// "missing": a permission problem must not read as a silent success.
fn probe(p: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn is_dir(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

fn is_file(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

/// Check one operation against the disk as it is now.
pub fn verify(op: &Operation) -> Verdict {
    let claimed = op.describe();
    match op {
        Operation::CreateDir { path } => match probe(path) {
            Ok(true) if is_dir(path) => Verdict::Confirmed(format!("the folder is there: {}", path.display())),
            Ok(true) => Verdict::NotConfirmed { claimed, evidence: format!("something is at {} but it is not a folder", path.display()) },
            Ok(false) => Verdict::NotConfirmed { claimed, evidence: format!("there is nothing at {}", path.display()) },
            Err(e) => Verdict::NotConfirmed { claimed, evidence: format!("{} could not be read: {e}", path.display()) },
        },
        Operation::CreateFile { path } => match probe(path) {
            Ok(true) if is_file(path) => Verdict::Confirmed(format!("the file is there: {}", path.display())),
            Ok(true) => Verdict::NotConfirmed { claimed, evidence: format!("something is at {} but it is not a file", path.display()) },
            Ok(false) => Verdict::NotConfirmed { claimed, evidence: format!("there is nothing at {}", path.display()) },
            Err(e) => Verdict::NotConfirmed { claimed, evidence: format!("{} could not be read: {e}", path.display()) },
        },
        Operation::Delete { path } => match probe(path) {
            Ok(false) => Verdict::Confirmed(format!("nothing is left at {}", path.display())),
            Ok(true) => Verdict::NotConfirmed { claimed, evidence: format!("it is still there: {}", path.display()) },
            Err(e) => Verdict::NotConfirmed { claimed, evidence: format!("{} could not be read, so I cannot say it is gone: {e}", path.display()) },
        },
        Operation::Rename { from, to } | Operation::Move { from, to } => {
            let at_to = probe(to);
            let at_from = probe(from);
            match (at_to, at_from) {
                (Ok(true), Ok(false)) => Verdict::Confirmed(format!("it is at {}", to.display())),
                (Ok(true), Ok(true)) => Verdict::NotConfirmed { claimed, evidence: format!("it is at {} but still at {} too", to.display(), from.display()) },
                (Ok(false), _) => Verdict::NotConfirmed { claimed, evidence: format!("there is nothing at {}", to.display()) },
                (Err(e), _) | (_, Err(e)) => Verdict::NotConfirmed { claimed, evidence: format!("the paths could not be read: {e}") },
            }
        }
        Operation::Copy { to, .. } => match probe(to) {
            Ok(true) => Verdict::Confirmed(format!("the copy is there: {}", to.display())),
            Ok(false) => Verdict::NotConfirmed { claimed, evidence: format!("there is nothing at {}", to.display()) },
            Err(e) => Verdict::NotConfirmed { claimed, evidence: format!("{} could not be read: {e}", to.display()) },
        },
        Operation::Shrink { to, .. } | Operation::Deck { to, .. } | Operation::DeckText { to, .. } => match probe(to) {
            Ok(true) => Verdict::Confirmed(format!("the new file is there: {}", to.display())),
            Ok(false) => Verdict::NotConfirmed { claimed, evidence: format!("there is nothing at {}", to.display()) },
            Err(e) => Verdict::NotConfirmed { claimed, evidence: format!("{} could not be read: {e}", to.display()) },
        },
        // A wallpaper is set on the desktop, not in a file Pawline owns; an image's saved path is in
        // the operation's detail text, not in the operation; undo is journal state. None of these is
        // checkable here, and none of them is claimed as verified.
        _ => Verdict::NotCheckable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pawline-verify-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn op_dir(path: &Path) -> Operation {
        Operation::CreateDir { path: path.to_path_buf() }
    }

    #[test]
    fn a_created_folder_is_confirmed_only_when_it_is_really_there() {
        let d = tmp("mkdir");
        let f = d.join("kitten paws");
        let op = op_dir(&f);
        // before the action runs, the check must not confirm it
        match verify(&op) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("nothing at"), "{evidence}"),
            v => panic!("{v:?}"),
        }
        std::fs::create_dir(&f).unwrap();
        match verify(&op) {
            Verdict::Confirmed(e) => assert!(e.contains("folder is there"), "{e}"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_file_where_a_folder_was_claimed_is_not_confirmed() {
        let d = tmp("wrongkind");
        let f = d.join("thing");
        std::fs::write(&f, b"x").unwrap();
        match verify(&op_dir(&f)) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("not a folder"), "{evidence}"),
            v => panic!("{v:?}"),
        }
        match verify(&Operation::CreateFile { path: f.clone() }) {
            Verdict::Confirmed(e) => assert!(e.contains("file is there"), "{e}"),
            v => panic!("{v:?}"),
        }
        // and a folder where a file was claimed is not confirmed either
        let g = d.join("folder");
        std::fs::create_dir(&g).unwrap();
        match verify(&Operation::CreateFile { path: g }) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("not a file"), "{evidence}"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_delete_is_confirmed_only_when_something_really_went() {
        let d = tmp("delete");
        let f = d.join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let op = Operation::Delete { path: f.clone() };
        match verify(&op) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("still there"), "{evidence}"),
            v => panic!("{v:?}"),
        }
        std::fs::remove_file(&f).unwrap();
        match verify(&op) {
            Verdict::Confirmed(e) => assert!(e.contains("nothing is left"), "{e}"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn a_move_is_confirmed_only_when_it_is_at_the_destination_and_not_the_old_place() {
        let d = tmp("move");
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"x").unwrap();
        let op = Operation::Move { from: a.clone(), to: b.clone() };
        match verify(&op) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("nothing at"), "{evidence}"),
            v => panic!("{v:?}"),
        }
        // a copy is not a move: both places is reported, not confirmed
        std::fs::copy(&a, &b).unwrap();
        match verify(&op) {
            Verdict::NotConfirmed { evidence, .. } => assert!(evidence.contains("still at"), "{evidence}"),
            v => panic!("{v:?}"),
        }
        std::fs::remove_file(&a).unwrap();
        match verify(&op) {
            Verdict::Confirmed(e) => assert!(e.contains("it is at"), "{e}"),
            v => panic!("{v:?}"),
        }
        // the same destination check covers a plain copy
        match verify(&Operation::Copy { from: b.clone(), to: b.clone() }) {
            Verdict::Confirmed(_) => {}
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn things_with_nothing_local_to_read_back_are_never_claimed_as_verified() {
        for op in [
            Operation::Answer { text: "hi".into() },
            Operation::Search { engine: crate::plan::SearchEngine::Web, query: "x".into() },
            Operation::List { path: std::env::temp_dir(), page: 1, contains: None },
            Operation::OpenApp { name: "Files".into(), argv: vec!["xdg-open".into(), "/".into()] },
            Operation::Undo { entry: 1, summary: "undo".into() },
        ] {
            assert_eq!(verify(&op), Verdict::NotCheckable, "{}", op.describe());
        }
    }
}
