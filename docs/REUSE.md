# Reusing other open-source projects

The user's instruction (2026-11-28): do not reinvent what already exists. Reuse code and designs from
other open-source projects where they fit, with proper attribution, and keep Pawline free and
dependency-light. Pawline is GPL-3.0; MIT and Apache-2.0 code can be combined with it, keeping the
original notice.

Rules applied here:
- Check the licence of the actual repository before using anything, not a summary of it.
- Keep the original notice (and its licence text) in `NOTICE`, and record what came from where below.
- Port with a reason. A Python or JavaScript implementation is not copied into a Rust program
  verbatim; the design is rewritten for Pawline's own operations, and the tests are Pawline's own.
- Never add a runtime dependency, an installer step or a paid service this way.

## JARVIS desktop (github.com/ankitjha67/JARVIS)

- Licence: **MIT, as declared in the repository's README** (`## License` -> `MIT`). Checked 2026-11-28:
  the repository has **no LICENSE file** (GitHub's `/license` endpoint answers 404), so the README is the
  only licence statement. Recorded honestly: MIT is compatible with GPL-3.0, but this is a README claim,
  not a licence file.
- Default branch is `master` (`main` answers 404). Repository created 2026-11-20, last push 2026-11-24
  at the time of reading (64 stars).
- Read only. Nothing was installed, cloned or run; files were fetched as raw text.

### Adopted: outcome verification (`src/jarvis/outcome_verify.py`)

Ported to `pawline-core/src/verify.rs` (design, rewritten in Rust, no Python copied):
- Their idea: after a tool runs, do not trust the tool's own report. Check the outcome
  (file exists / changed, exit code, page state) and return verified + evidence + a suggestion.
- Pawline's version: only the local filesystem is checkable, so `verify()` covers folder and file
  creation, delete, rename, move, copy, shrink, deck save and reviewed-draft save, and answers
  `NotCheckable` for online answers, searches, launches and undo. A path that cannot be read (permission
  error) is reported as unreadable, never as success or as missing.
- Wired in `pawline-native/src/bridge.rs` (`with_verification`): both the direct and the
  approved-card paths append one plain line when the disk disagrees with what Pawline just said, and
  name "undo all". A matching plan's reply is byte-for-byte unchanged, and a mismatch never undoes
  anything by itself.
- Difference from theirs: no confidence score. A file either is there or is not; a made-up percentage
  would be a claim Pawline cannot back.

### Adopted: risk tiers (`src/jarvis/policy.py`)

Ported to `pawline-core/src/policy.rs` (design, rewritten in Rust):
- Their model: T0 observe / T1 reversible / T2 consequential / T3 destructive, decided in the core,
  never by the model and never by the UI. Pawline now classifies every operation the same way, and
  `Operation::needs_confirmation` follows from the tier instead of a hand-maintained list.
- What this buys: the classification is an exhaustive match, so a new operation cannot be added
  without deciding its tier. Before this, a new operation that nobody added to the old list would
  have run without a card.
- Tests: one of every operation is classified, the confirmation rule is checked against the tier for
  all of them, a delete is the only destructive tier and always asks, and reads / creates / copy /
  rename stay card-free (today's behaviour, now pinned).
- Not adopted: taint tracking (once a run reads outside content, everything asks) and session grants
  with an autonomy mode. Pawline has no autonomy modes and no session grants: every consequential or
  destructive step already asks, so the extra machinery would have nothing to switch off.

### Adopted: queryable action history (`src/jarvis/tools/action_history_tools.py`)

Their idea, Pawline's implementation: a question like "did that work?" is answered from what Pawline
recorded, not from memory. No code ported; the journal and the verifier Pawline already had are the
source, which is why this is recorded as an adopted *idea* rather than a port.
- `journal::recent` lists the newest committed or undone changes, newest first; aborted steps never
  appear, and the limit keeps the newest.
- `journal::render_recent` answers in plain words, and for each entry it reads the disk back with the
  verifier: "and the disk agrees now: ...", "but the disk does not agree: ...", or "recorded in the
  undo journal" when there is nothing local to read (a wallpaper).
- Phrases: "did that work?", "did it work", "did the last thing work", "what did you just do",
  "what did you do", "action history", "show my action history". Read-only: no card, nothing sent,
  nothing changed, and it says so.

### Adopted: sensitive-path refusal (`src/jarvis/policy.py`)

Their `_SENSITIVE_DIR_PARTS` / `_SENSITIVE_NAME_RE` lists, rewritten in Rust as
`pawline-core/src/policy.rs::sensitive_path` and enforced in `validate::real_confine`, so every
operation is covered. Their regex became explicit prefix/suffix rules so the reason shown to the user
is explainable. Tests: ten refused paths, five allowed ones, and a bridge test where deleting
`.ssh/id_ed25519` is refused with the key untouched.

### Not adopted (yet), with the reason

- `hotkeys.py` global hotkeys: theirs use Win32 RegisterHotKey / macOS Carbon. The Linux equivalent is
  an X11 key grab on the root window, which is a real change to Pawline's event loop, not a port.
