# Checking the panel by hand in a headless sandbox

Written down because the same two mistakes cost time twice. Everything here is headless X11
(Xvfb, 1024x768, debug or release binary) and says nothing about Wayland or real hardware.

## Start it

```
Xvfb :164 -screen 0 1024x768x24 &
# wait until the display answers, then:
HOME=/tmp/pw-check ./target/debug/pawline &        # add PAWLINE_PERF=1 for frame timings
sleep 7
```

Start the display, the app, the clicks and the screenshot in **one** bash call: detached processes
are killed when the call returns. A long build is different - see the note at the bottom.

## Two things that look like bugs and are not

1. **Pawline starts collapsed, as a 68x68 orb near the top-right.** The first click has to land on
   the orb (screen 978,46 works at 1024x768). A click anywhere else does nothing, and the panel stays
   collapsed - so a click on the gear position afterwards just expands the panel instead of opening
   Settings. Expand first, then click what you meant.
2. **Typing works without clicking first.** The window takes keyboard focus when it appears, so a
   test that types a request straight away passes even though no click was ever registered. Do not
   read that as "the click worked".

## Open Settings

```
xdotool mousemove 978 46 click 1   # expand from the orb
sleep 1
xdotool mousemove 954 41 click 1   # the gear, in the expanded 440-wide card
sleep 1
import -window root /downloads/settings.png
```

Ctrl+comma does the same thing once the panel is expanded, but only when it has keyboard focus.

## Answer a confirm card

The card focuses Cancel. `xdotool key Left` then `xdotool key Return` approves; `Return` alone
cancels. Typing "yes" or "no" never approves anything.

## Frame timings

`PAWLINE_PERF=1` prints `PERF paint_ms=.. bg_ms=.. present_ms=..` per frame on stderr. Median the
lines to get a number; do not quote a single frame. Measured values are in docs/EXPERIMENTS.md
(release: 4.0-4.2 ms paint per typing frame, 0.5 ms present).

## Long builds

A release build takes about 3.5 minutes here and does not fit in one bash call, but a build started
detached survives the call returning:

```
nohup setsid bash -c 'cd ~/pawline && cargo build --release -p pawline-native --bin pawline > /tmp/rb.log 2>&1; echo done > /tmp/rb.done' &
```

Then poll `/tmp/rb.done` in later calls. Without `setsid` the process is killed with the call.
