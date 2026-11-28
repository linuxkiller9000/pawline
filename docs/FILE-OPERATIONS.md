# File operations and their boundaries (item 21 review)

One place that says what Pawline may do to a file, what stops it, and what is still open. Written from
the code at this commit, with the tests that pin each rule named.

## The operations

`filesgate::changes_files` is the list of operations that touch a file or the desktop: create folder,
create file, delete, rename, move, copy, shrink (a new smaller video), deck save, reviewed-draft save,
wallpaper, undo, generated image. Anything not on it (list, answer, search, weather, online chat, app
launch) writes nothing. A test pins the list, so a new operation has to be classified on purpose.

Risk tiers (`policy::tier`, ported from JARVIS) give each operation a level: read only, reversible,
asks first, always asks. `Operation::needs_confirmation` follows the tier, and the tier match is
exhaustive, so a new operation cannot slip in without a decision.

## What stops a write

1. **Home confinement** (`validate::real_confine`): every path is canonicalized at its deepest existing
   ancestor and re-joined, so a symlinked parent cannot smuggle a write outside the home area, even for
   a child that does not exist yet. Outside the root is refused, not silently clamped.
2. **No overwrite** (`validate::refuse_overwrite`): a destination that already exists is refused; there
   is no overwrite feature, so nothing replaces a file the user has.
3. **Read-only mode, twice** (`filesgate`): the plan is refused when "File changes" is BLOCKED, and
   `execute_plan` checks again, so a card confirmed before the switch was flipped still writes nothing.
4. **A card for anything consequential**, Cancel focused, and typing never approves one.
5. **Stop at the first failure**: a plan that fails partway returns the completed steps, reports the
   failed one, and never continues. Those completed steps are in the undo journal, and the reply says so.

## What can be put back

- Journal: `.local/share/pawline/journal.jsonl` (append-only lines: intent, commit, abort, undo).
- Deletes move the item into `.local/share/pawline/trash` and are restored from there.
- Creates are undone only if the item is still untouched; a file made since a delete is never
  overwritten by an undo (test `bf88158`), and an undo of a move that was already moved again refuses.
- `did that work?` reads the journal back and checks the disk with the same verifier.

## After the fact

Every completed plan is read back from disk (`pawline-core/src/verify.rs`). A step the disk disagrees
with is reported in plain words with "undo all" offered; nothing is undone automatically. Operations
with no local state to read (online answers, searches, launches, wallpaper, undo) are reported as not
checkable rather than as verified.

## Private files

Settings and the opt-in conversation file are created with mode 0600 on Linux. The conversation file is
off by default and contains only plain chat lines. Nothing else Pawline writes is private data.

## Open, stated plainly

- **Sensitive paths are refused now** (2026-11-28): `policy::sensitive_path` refuses anything inside
  `.ssh`, `.gnupg`, `.aws`, `.azure`, `.kube`, `.docker`, `.password-store`, `keychains`, `user data`,
  `login data` or `cookies`, and any file named like a key, token store, password database, browser
  cookie file or wallet. The check sits in `validate::real_confine`, so it covers every operation at
  the one place all paths pass through, and the reply says why in plain words. Adopted from JARVIS's
  `_SENSITIVE_DIR_PARTS` / `_SENSITIVE_NAME_RE` (MIT, docs/REUSE.md). Tests: `policy` unit test with
  ten refused and five allowed paths, and a bridge test proving a delete of `.ssh/id_ed25519` is
  refused with no card and the key untouched. Still open: this is a name list, not a content scanner,
  and a secret stored under an ordinary name is not caught.
- No per-folder permissions, no runtime traffic audit on real hardware, Windows unverified.
- **The confinement is now re-checked at execution time** (2026-11-28): every operation resolves each
  part of its path that exists at that moment (`DirectFsBackend::rel`, `pawline-core/src/exec.rs`) and
  refuses the whole operation if any part has become a symlink leading outside the root, or if the path
  now matches `policy::sensitive_path`. The reply says the path "now points outside ... (it changed
  after the card was shown); nothing was changed". Test: `symlink_swapped_after_card_is_refused` in
  `pawline-core/tests/hardening.rs` builds a card, swaps a folder for a symlink outside, then swaps a
  file for one, and proves both are refused with no completed work and the outside files untouched.
  Still open: a path that is swapped *after* this check but before the final system call is a much
  smaller window, not zero, and nothing here defends against a hostile process running as the same user.

## Logging review (item 21, 2026-11-28)

What Pawline writes about itself, and what it does not:

- **No logging framework and no log file.** Nothing calls a logger; there is no `env_logger`, no log
  path, and no "debug log" the user can turn on.
- **stderr is diagnostics only**: usage text, the PERF timing line (a duration and a boolean, no text),
  the X11 event trace behind an explicit flag (which prints "key (symbol not logged)"), and start-up
  errors. None of them prints the user's request, file contents or paths beyond the error itself.
- **One temp file**: `pawline-runner-<pid>.log` in the temp folder holds the llama-server child's own
  output so it does not flood the terminal. It is the model runner's text, not the user's request or
  files, and it is overwritten on each run by pid.
- **Errors are shown in the window**, in the reply bubble, not appended to a file.
- Not covered: the child runner could in principle print a prompt it was given; that output is the
  runner's own and is not inspected. A prompt is only sent when the user asks for a vision or screen
  answer, after a card.
