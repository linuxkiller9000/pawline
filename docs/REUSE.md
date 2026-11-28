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

### Not adopted (yet), with the reason

- `policy.py` risk tiers (T0 observe / T1 reversible / T2 consequential / T3 destructive) and taint
  tracking: the model is worth having, but Pawline already asks before every file change and never lets
  typing approve a card, so the tier table would restate existing behaviour until it drives something.
  Next step: use it to make "destructive always needs a click, even with a session grant" explicit.
- `hotkeys.py` global hotkeys: theirs use Win32 RegisterHotKey / macOS Carbon. The Linux equivalent is
  an X11 key grab on the root window, which is a real change to Pawline's event loop, not a port.
- `tools/action_history_tools.py` queryable action history: Pawline has the undo journal and saved
  actions; a "did that work?" question should read those, which is a Pawline design, not a port.
