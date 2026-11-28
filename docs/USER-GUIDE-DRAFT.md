# Pawline user guide (DRAFT, item 25 prep, PARTIAL)

Status: written from code inspection at the integrated successor line. Not a release document. Items marked UNVERIFIED have not been run on the real target.

## Where Pawline keeps files (inventory verified by a live file-diff run)
Data folder: $PAWLINE_DATA, else $XDG_DATA_HOME/pawline, else ~/.local/share/pawline (Windows: %LOCALAPPDATA%\pawline, Windows UNVERIFIED, never run).
Files the code writes there (verified 2026-11-26 by running the app with an empty temporary data folder and exercising features, Xvfb debug build):
- ui-settings.txt: UI settings. First launch writes nothing; this appears with the first settings change.
- frequent-folders.json: folder usage counts (written after a folder action).
- task-memory.json: steps-only task memory (no request text, hashed key). Written only after a success.
- search-memory.json: remembered searches (not exercised in the diff run; written on search use).
- history.txt: chat history. Written ONLY if the user turns history on (default OFF), and only what is submitted from then on. Switching it off deletes the file.
- history-named-<name>.txt: a conversation you named and switched away from ("name this conversation X", "switch to conversation X"). Only with history on.
- history-archived-<number>.txt: a dead copy made when you say "new conversation". Only with history on.
- current-conversation: which named conversation is live (one line). Only with history on.
All four are plain text, not encrypted, readable by anyone who can read your account files. Turning history OFF, or "delete our saved conversation", removes every one of them. "list conversations", "search history for X" and "export history" read them; export asks first and writes one new file where you say.
- models/ (you put model folders here yourself, e.g. moonshine-*, ggml .bin). Pawline downloads nothing for voice. Also sherpa/ if you install sherpa-onnx there.
Working folder ($PAWLINE_ROOT, else your home folder) has its own Pawline area at .local/share/pawline/ (by design: the undo journal and trash must stay on the same filesystem as the files they track):
- journal.jsonl: the undo journal (write-ahead records of file changes).
- trash/: what Pawline deleted, for undo.
- wallpapers/: copies made when setting wallpapers.
With default settings the data folder and this area are the same place (~/.local/share/pawline); they differ only if you set PAWLINE_DATA or XDG_DATA_HOME elsewhere.
Runtime: $XDG_RUNTIME_DIR/pawline-swaybg.pid while a wallpaper helper runs.
Not in this inventory, check before claiming: caches or model files created by the AI engine library, desktop entries, autostart, Start Menu entries. The installer does not exist, so none are created by us.
Files the user asks Pawline to create or move (documents, folders, decks) are the user's and are NOT removed by uninstall.

## Clean uninstall (Linux)
1. Quit Pawline (and its wallpaper helper if running).
2. Delete the binary you installed.
3. Delete the data folder above. This removes memory, settings, history and any models you placed there. Move models out first if you want to keep them.
4. Delete .local/share/pawline/ inside your working folder (the undo journal, the Pawline trash and wallpaper copies). Check trash/ first if you want anything back.
5. Nothing else is written by Pawline itself. Verified by a sandbox before/after file diff with temporary folders (2026-11-26); a real-install diff is still owed before release.

## Install a test build (Linux, no installer)
There is no installer, no package and no auto-update. A test build is a single executable attached to a
GitHub pre-release (assets: `pawline-<tag>-linux-x86_64` and `SHA256SUMS.txt`):
1. Download both files from the release page.
2. Check the hash: `sha256sum pawline-<tag>-linux-x86_64` must equal the line in `SHA256SUMS.txt`.
3. Make it runnable and start it: `chmod +x pawline-<tag>-linux-x86_64` then `./pawline-<tag>-linux-x86_64`
   (rename it to `pawline` if you like). Put it somewhere on your `PATH` if you want to start it by name,
   including the `pawline --ctl show` / `pawline --ctl stop` shortcuts described in docs/HOTKEYS.md.
4. It needs only glibc: the build job fails if the binary needs anything else. It does not create a
   desktop entry, an autostart entry or a Start Menu entry, and it does not ask for root.
The binary is unsigned (no signing is authorized), so your desktop may warn about an unknown program.
Uninstalling is deleting the binary plus the data folder - see "Clean uninstall" above.

## Build
cargo build --release -p pawline-native (Linux, needs the native libraries of the AI engine; see README.md). The sandbox build needed pkg-config paths and a static engine library; exact environment is in docs/WAYLAND-SMOKE.md and the shipping notes. Windows: cross-build check only, never run.

## Settings (the 13 rows, defaults first)
Theme (Dusk/Ocean/Forest/Rose/Contrast - Contrast is the high-contrast one), Colours drift (on), Reduced motion (off; pauses drift whatever its switch says), Speak replies aloud (off), Text size (100/125/150%), Offline mode (off; Pawline's own online requests only, not apps you open), Microphone (allowed; BLOCKED records nothing), Keep conversation on this computer (OFF), AI suggestions (on; the small embedded local model, never the network), Speech rate (normal), File changes (allowed; BLOCKED = read-only, no card and no change), Voice (engine default; espeak voices only), Screen model file and Voice model file (where the GGUF and speech model live; Enter picks a file). The settings file holds only these switches, no message text. "reset settings" restores text size, theme, drift, spoken replies and voice; it does not touch offline mode, the microphone block, the saved-conversation switch, reduced motion or the file-changes block, and it deletes nothing.
Keyboard: Ctrl+, opens and closes Settings (Up/Down choose, Enter applies). Ctrl+C copies the last reply (clicking a reply copies it), Ctrl+V pastes, Ctrl+R replies to a message. `copy the conversation` copies the whole chat to the clipboard; `copy the last 5 messages` copies a tail. The copied text is plain lines ("You: ..." / "Pawline: ..."), taken from what is on screen; nothing is sent anywhere.

## Offline
The app works without a network for local features. Anything online asks first with a disclosure card. The software offline gate is not a firewall. Per-route privacy statements are in docs/SECURITY-AUDIT.md; not a blanket claim.

## Platforms and limits
Verified in the sandbox: headless sway/Wayland, an X11 virtual display, and headless XFCE and KDE on X11 (docs/MASTER-CHECKLIST.md row 23). UNVERIFIED: niri, KDE Wayland, real GPU, fractional scale, multi-monitor, orb drag, paste into Pawline, Windows, and the user's N5010.
Dependency warnings visible (unmaintained, no fix available): rustybuzz 0.20.1 RUSTSEC-2026-0206, ttf-parser 0.25.1 RUSTSEC-2026-0192.

## Troubleshooting (draft)
- No voice input: STT tools/models not installed; Pawline says so and downloads nothing. The setup Pawline suggests (also what its message prints):
  1. Install sherpa-onnx from the AUR (provides the sherpa-onnx-offline command): `yay -S sherpa-onnx`
  2. Get the free MIT Moonshine model (about 240 MB unpacked):
     `mkdir -p ~/.local/share/pawline/models && cd ~/.local/share/pawline/models`
     `wget https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-tiny-en-int8.tar.bz2`
     `tar xf sherpa-onnx-moonshine-tiny-en-int8.tar.bz2`
     `mv sherpa-onnx-moonshine-tiny-en-int8 moonshine-tiny-en-int8`
  Pawline finds sherpa-onnx-offline on PATH (or ~/.local/share/pawline/sherpa/bin/) and the first complete moonshine-* folder in ~/.local/share/pawline/models/. Alternatives: whisper.cpp (whisper-cli + a ggml .bin model in that models folder) or PAWLINE_STT_CMD. All of it is offline; no online speech service is ever used.
- Nothing remembered: history is off by default.
- "I checked the result on disk and it does not match what I just said": Pawline reported a step and then
  could not see it on disk. Nothing else was changed. Say `did that work?` for the detail, and `undo all`
  if the step should be put back. This is the check doing its job, not a second action.
- "remove llama server" says there is nothing at the folder: Pawline never installed one under that home
  folder. Nothing was removed. The install card can download it again if you want it.
- A confirm card is on screen and you do not want the action: press `Cancel` (it starts focused). Typing
  "no" or "yes" never approves a card; only the buttons and Enter on the focused button do.
- `version` says which build you have and reminds you that nothing updates itself in the background.

- Wayland input problems: see docs/WAYLAND-SMOKE.md.

## Commands added 2026-11-28

- `did that work?` (also `what did you just do`, `action history`): lists the newest file changes Pawline
  made, newest first, and reads the disk back for each one. Read-only: nothing is changed, nothing is
  sent, and it says so. `undo all` still puts the newest one back.
- `version` (also `what version is this`): the build version, and the plain fact that Pawline does not
  update itself or check for updates in the background.
- `remove llama server`: shows a card naming the exact folder Pawline installed and its size; only
  Approve deletes it. Your own model files, settings and conversations are not touched.
- Summon and stop keys: Pawline cannot grab keys on Wayland, so your desktop owns the shortcut and calls
  `pawline --ctl show` or `pawline --ctl stop`. The niri binds are in `docs/HOTKEYS.md`.

Settings has 13 rows (not 12): theme, text size, reduced motion, colour drift, speak replies, speech
rate, voice, microphone block, offline mode, file changes, keep conversation, AI suggestions, and the
screen and voice model files.
