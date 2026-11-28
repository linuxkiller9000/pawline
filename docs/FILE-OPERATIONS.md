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

- **Sensitive paths are not refused today.** Nothing stops a request naming `~/.ssh/id_ed25519`, a
  `.env` file, a browser cookie database or a wallet file. JARVIS refuses these by policy
  (`src/jarvis/policy.py`, the `_SENSITIVE_DIR_PARTS` / `_SENSITIVE_NAME_RE` lists); that list is the
  next slice here, and it is the most valuable open item in this document.
- No per-folder permissions, no runtime traffic audit on real hardware, Windows unverified.
- The confinement is checked at planning time; there is no second canonicalization at execution time,
  so a symlink swapped in between the card and the click is not re-checked. Not measured, not claimed.
