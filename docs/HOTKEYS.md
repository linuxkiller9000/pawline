# Summon and stop keys (what honestly works on each desktop)

Pawline does not register a global keyboard grab. On his Dell, the session is **niri, which is
Wayland**: a Wayland client cannot grab keys system-wide, and an X11 grab (XGrabKey) would only ever
work inside an X11 session or under XWayland, not on niri. So the honest way to get a summon key and
a stop key is to let the compositor own the shortcut and call Pawline's own control socket.

The socket already exists for panel widgets: `$XDG_RUNTIME_DIR/pawline.sock`, mode 0600, owner only,
and it accepts five fixed words - `toggle`, `show`, `hide`, `stop`, `status`. Nothing sent over it is
ever treated as a request, a command or a path.

## niri (Wayland, his machine)

Add to `~/.config/niri/config.kdl`:

    binds {
        // Summon the command bar
        Mod+J { spawn "pawline" "--ctl" "show"; }
        // Kill switch: abandon the running request and stop speech
        Mod+Shift+Escape { spawn "pawline" "--ctl" "stop"; }
    }

Then `niri msg action reload-config` (or restart niri). The same two commands work from a terminal,
a script, or any launcher:

    pawline --ctl show
    pawline --ctl stop

## What each one does

- `show`: opens the window (the command bar is the input box at the bottom; it already has focus).
- `stop`: abandons the request that is running and stops speaking. An open confirm card is left
  alone on purpose: nothing runs without a click, so there is nothing there to cancel. Say `Cancel`
  on the card if you want it gone.
- `toggle` / `hide`: as before, for panels.
- `status`: `idle`, `working`, or `hidden`, for a panel widget.

## Other desktops

- GNOME / KDE / XFCE: the same `pawline --ctl show|stop` command in a custom shortcut.
- X11 sessions: the same commands work; Pawline does not grab keys itself, so the desktop owns the
  shortcut there too.
- Windows: the control socket is Unix-only, so there is no summon key there yet.

Limits, stated plainly: there is no built-in hotkey, no key grab, and nothing runs in the background
waiting for a key. If the desktop shortcut is not set, there is no summon key. This was tested by
sending the words over the socket, not by pressing the bound keys on his machine.
