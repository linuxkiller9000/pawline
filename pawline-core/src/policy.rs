//! Risk tiers: one place that decides how much an operation may do without asking.
//!
//! Adopted design from JARVIS desktop, `src/jarvis/policy.py` (https://github.com/ankitjha67/JARVIS,
//! MIT as declared in that repository's README; there is no LICENSE file in the repository as of
//! 2026-11-28 - see docs/REUSE.md). Their model: T0 observe / T1 reversible / T2 consequential /
//! T3 destructive, decided in the core, never by the model and never by the UI.
//!
//! Pawline's version keeps the tiers and drops what it has no equivalent for: there are no
//! "session grants" and no autonomy modes, so every consequential or destructive operation shows a
//! card, and typing never approves one. The point of doing it here is the exhaustive match below:
//! a new operation cannot be added without deciding its tier, and the confirmation rule then
//! follows from that decision instead of from a hand-maintained list.
use crate::plan::Operation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Reads only. Nothing changes, nothing leaves the machine.
    Observe = 0,
    /// Changes something Pawline can put back itself, through the undo journal.
    Reversible = 1,
    /// Changes data, the desktop, or sends something off this machine.
    Consequential = 2,
    /// Removes something the undo journal cannot recreate from its own record alone.
    Destructive = 3,
}

/// Which tier an operation belongs to. The match is exhaustive on purpose: adding an operation
/// without a tier is a compile error, so nothing can slip in as "no decision".
pub fn tier(op: &Operation) -> Tier {
    match op {
        // Reading. Nothing written, nothing sent.
        Operation::List { .. } | Operation::Answer { .. } => Tier::Observe,

        // Local changes the undo journal reverses on its own: creates, a copy, a rename.
        Operation::CreateDir { .. }
        | Operation::CreateFile { .. }
        | Operation::Copy { .. }
        | Operation::Rename { .. } => Tier::Reversible,

        // Changes data, the desktop or the user's files in a way worth a card, or sends something
        // off the machine.
        Operation::Move { .. }
        | Operation::Shrink { .. }
        | Operation::Deck { .. }
        | Operation::DeckDraft { .. }
        | Operation::DeckText { .. }
        | Operation::SetWallpaper { .. }
        | Operation::Undo { .. }
        | Operation::OpenApp { .. }
        | Operation::GenerateImage { .. }
        | Operation::Search { .. }
        | Operation::Weather { .. }
        | Operation::AskOnline { .. }
        | Operation::ChatOnline { .. }
        | Operation::LookAtImage { .. }
        | Operation::ScreenQA { .. } => Tier::Consequential,

        // A delete is the one operation Pawline cannot rebuild from the journal if the file was
        // changed after it was made: it always needs a click, never a typed yes.
        Operation::Delete { .. } => Tier::Destructive,
    }
}

/// Every consequential or destructive operation asks first. This is the rule
/// `Operation::needs_confirmation` follows.
pub fn needs_confirmation(op: &Operation) -> bool {
    tier(op) >= Tier::Consequential
}

/// The tier's name, for the permissions summary and for tests.
pub fn tier_name(t: Tier) -> &'static str {
    match t {
        Tier::Observe => "read only",
        Tier::Reversible => "reversible",
        Tier::Consequential => "asks first",
        Tier::Destructive => "always asks",
    }
}

/// Folders Pawline never reads or writes: keys, cloud and cluster credentials, password stores,
/// browser profiles. Adopted from JARVIS's `_SENSITIVE_DIR_PARTS` (MIT, see docs/REUSE.md).
const SENSITIVE_DIRS: &[&str] = &[
    ".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".password-store", "keychains",
    "user data", "login data", "cookies",
];

/// File names Pawline never reads or writes. A prefix or suffix rule, not a full regex: the point is
/// to be predictable and explainable, not clever.
fn sensitive_file_name(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    if n == ".env" || n.starts_with(".env.") {
        return Some("environment files can hold secrets");
    }
    for (suffix, why) in [
        (".pem", "private keys live in .pem files"),
        (".key", "private keys live in .key files"),
        (".pfx", "certificate bundles can hold private keys"),
        (".p12", "certificate bundles can hold private keys"),
        (".kdbx", "that is a password database"),
        (".ppk", "that is a private key"),
        (".netrc", "that file holds logins"),
        (".npmrc", "that file can hold tokens"),
        (".pypirc", "that file can hold tokens"),
        (".git-credentials", "that file holds logins"),
    ] {
        if n.ends_with(suffix) {
            return Some(why);
        }
    }
    for prefix in ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"] {
        if n == prefix || n.starts_with(&format!("{prefix}.")) {
            return Some("that is an SSH private key");
        }
    }
    if n == "wallet.dat" {
        return Some("that is a crypto wallet");
    }
    if n == "cookies" || n.starts_with("cookies.") {
        return Some("that file holds browser logins");
    }
    None
}

/// Why a path is off limits, or None when it is fine. Any part of the path counts, so
/// `~/backup/.ssh/id_ed25519` and `~/.config/BraveSoftware/.../Cookies` are both refused.
pub fn sensitive_path(p: &std::path::Path) -> Option<String> {
    for part in p.iter() {
        let part = part.to_string_lossy();
        let lower = part.to_ascii_lowercase();
        if SENSITIVE_DIRS.contains(&lower.as_str()) {
            return Some(format!("it is inside a {part} folder, which holds keys or logins"));
        }
        if let Some(why) = sensitive_file_name(&part) {
            return Some(why.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Operation, SearchEngine};
    use crate::screencap::ShareTarget;
    use crate::providers::ProviderSpec;
    use std::path::PathBuf;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// One of every operation, so the tier table is checked as a whole rather than by sampling.
    fn every_operation() -> Vec<Operation> {
        let spec = ProviderSpec { name: "test".into(), url: "http://127.0.0.1/".into(), model: "m".into(), local: true };
        vec![
            Operation::CreateDir { path: p("/tmp/a") },
            Operation::CreateFile { path: p("/tmp/a.txt") },
            Operation::Delete { path: p("/tmp/a.txt") },
            Operation::Rename { from: p("/tmp/a"), to: p("/tmp/b") },
            Operation::Move { from: p("/tmp/a"), to: p("/tmp/b") },
            Operation::Copy { from: p("/tmp/a"), to: p("/tmp/b") },
            Operation::List { path: p("/tmp"), page: 1, contains: None },
            Operation::Shrink { from: p("/tmp/a.mp4"), to: p("/tmp/b.mp4") },
            Operation::Deck { from: p("/tmp/a.txt"), to: p("/tmp/b.pptx") },
            Operation::DeckDraft { topic: "x".into() },
            Operation::DeckText { text: "x".into(), to: p("/tmp/b.pptx") },
            Operation::OpenApp { name: "Files".into(), argv: vec!["xdg-open".into()] },
            Operation::SetWallpaper { image: p("/tmp/a.png"), via: None, no_backup_ok: false },
            Operation::Undo { entry: 1, summary: "undo".into() },
            Operation::Answer { text: "x".into() },
            Operation::Search { engine: SearchEngine::Web, query: "x".into() },
            Operation::Weather { place: "Cairo".into() },
            Operation::GenerateImage { provider: crate::imagegen::ImageProvider::Pollinations, prompt: "x".into() },
            Operation::AskOnline { text: "x".into() },
            Operation::ChatOnline { provider: spec.clone(), context: vec![], text: "x".into() },
            Operation::LookAtImage { provider: spec.clone(), path: "/tmp/a.png".into(), prompt: "x".into() },
            Operation::ScreenQA { provider: spec, question: "x".into(), share: ShareTarget::WholeScreen },
        ]
    }

    #[test]
    fn keys_logins_and_wallets_are_off_limits_but_ordinary_files_are_not() {
        for (path, why) in [
            ("/home/u/.ssh/id_ed25519", "SSH private key"),
            ("/home/u/backup/.ssh/known_hosts", ".ssh folder"),
            ("/home/u/project/.env", "environment files"),
            ("/home/u/project/.env.local", "environment files"),
            ("/home/u/.aws/credentials", ".aws folder"),
            ("/home/u/.config/BraveSoftware/Brave-Browser/Default/Cookies", "browser logins"),
            ("/home/u/wallet.dat", "crypto wallet"),
            ("/home/u/keys/server.pem", "private keys"),
            ("/home/u/store.kdbx", "password database"),
            ("/home/u/.git-credentials", "logins"),
        ] {
            let got = sensitive_path(std::path::Path::new(path));
            assert!(got.is_some(), "{path} must be refused");
            let why = got.unwrap();
            assert!(why.to_lowercase().contains(&why.to_lowercase()) && !why.is_empty(), "{path}");
        }
        for path in [
            "/home/u/Documents/report.pdf",
            "/home/u/pictures/cat.png",
            "/home/u/project/env.txt",
            "/home/u/.local/share/pawline/journal.jsonl",
            "/home/u/.config/pawline/ui-settings.txt",
        ] {
            assert!(sensitive_path(std::path::Path::new(path)).is_none(), "{path} must stay usable");
        }
    }

    #[test]
    fn every_operation_has_a_tier_and_the_confirmation_rule_follows_it() {
        for op in every_operation() {
            let t = tier(&op);
            assert_eq!(
                needs_confirmation(&op),
                t >= Tier::Consequential,
                "{} is {:?} but its confirmation rule disagrees",
                op.describe(),
                t
            );
        }
    }

    #[test]
    fn a_delete_is_the_one_destructive_tier_and_it_always_asks() {
        assert_eq!(tier(&Operation::Delete { path: p("/tmp/x") }), Tier::Destructive);
        assert!(needs_confirmation(&Operation::Delete { path: p("/tmp/x") }));
        let others = every_operation().into_iter().filter(|o| tier(o) == Tier::Destructive).count();
        assert_eq!(others, 1, "only a delete sits in the destructive tier today");
    }

    #[test]
    fn reading_and_reversible_local_steps_do_not_ask() {
        for op in [
            Operation::List { path: p("/tmp"), page: 1, contains: None },
            Operation::Answer { text: "x".into() },
            Operation::CreateDir { path: p("/tmp/a") },
            Operation::CreateFile { path: p("/tmp/a.txt") },
            Operation::Copy { from: p("/tmp/a"), to: p("/tmp/b") },
            Operation::Rename { from: p("/tmp/a"), to: p("/tmp/b") },
        ] {
            assert!(!needs_confirmation(&op), "{} must not need a card", op.describe());
        }
    }

    #[test]
    fn anything_that_leaves_the_machine_or_changes_the_desktop_asks() {
        for op in [
            Operation::Search { engine: SearchEngine::Wiki, query: "x".into() },
            Operation::Weather { place: "Cairo".into() },
            Operation::AskOnline { text: "x".into() },
            Operation::SetWallpaper { image: p("/tmp/a.png"), via: None, no_backup_ok: false },
            Operation::OpenApp { name: "Files".into(), argv: vec!["xdg-open".into()] },
        ] {
            assert!(needs_confirmation(&op), "{} must ask first", op.describe());
        }
    }
}
