#!/usr/bin/env bash
# copymode under VTE, the terminal engine of GNOME Terminal.
#
# The relay is started in an off-screen VteTerminal (never shown) the way
# GNOME Terminal starts a shell, and keys are typed into it. VTE draws what
# the relay sends, so this checks the real thing: that copy mode shows the
# screen as it was, that leaving it brings back the screen, the cursor and
# the scrollback untouched, and that the terminal still sees whether a
# program is running (what GNOME Terminal asks before closing a tab).
#
# Skips when the VTE introspection data or a display is missing.

set -uo pipefail

unset TMUX TMUX_PANE COPYMODE_TTY COPYMODE_DISABLE

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${COPYMODE_BIN:-${repo_root}/target/release/copymode}

if [[ ! -x ${bin} ]]; then
  printf 'SKIP: %s is not built (cargo build --release)\n' "${bin}" >&2
  exit 0
fi
if ! command -v python3 >/dev/null 2>&1; then
  printf 'SKIP: python3 is not installed\n' >&2
  exit 0
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/copymode-vte.XXXXXX") || exit 1
trap 'rm -rf -- "${work}"' EXIT

python3 -I - "${bin}" "${work}" <<'PY'
import os, sys, time

try:
    import gi
    gi.require_version("Gtk", "3.0")
    gi.require_version("Vte", "2.91")
    from gi.repository import GLib, Gtk, Vte
    if not Gtk.init_check(sys.argv)[0]:
        raise RuntimeError("no display")
except Exception as exc:  # missing typelib or display
    print(f"SKIP: VTE is not available: {exc}", file=sys.stderr)
    sys.exit(0)

binary, work = sys.argv[1:3]
copied_file = os.path.join(work, "copied")
failures, checks = [], 0


def pump(ms):
    loop = GLib.MainLoop()
    GLib.timeout_add(ms, loop.quit)
    loop.run()


def expect(label, want, got):
    global checks
    checks += 1
    if want != got:
        failures.append(f"FAIL: {label}\n  expected: {want!r}\n  actual:   {got!r}")


env = {k: v for k, v in os.environ.items() if not k.startswith(("TMUX", "COPYMODE"))}
env.update(TERM="xterm-256color", PS1="$ ", ENV="", HOME=work, XDG_CONFIG_HOME=os.path.join(work, "config"),
           COPYMODE_COPY_COMMAND=f"cat > '{copied_file}.tmp' && mv '{copied_file}.tmp' '{copied_file}'")

# An off-screen window: VTE lays the terminal out and draws it as it would
# in GNOME Terminal, and nothing appears on the desktop.
term = Vte.Terminal()
window = Gtk.OffscreenWindow()
window.add(term)
term.set_size(80, 24)
term.set_size_request(80 * term.get_char_width(), 24 * term.get_char_height())
term.set_scrollback_lines(10000)
window.show_all()
pump(200)
ROWS, COLS = term.get_row_count(), term.get_column_count()
exited = []
term.connect("child-exited", lambda _t, status: exited.append(status))
ok, child = term.spawn_sync(Vte.PtyFlags.DEFAULT, work, [binary, "--", "/bin/sh"],
                            [f"{k}={v}" for k, v in env.items()], GLib.SpawnFlags.DEFAULT, None, None, None)
if not ok:
    sys.exit("FAIL: VTE could not start the relay")
pty_fd = term.get_pty().get_fd()


def text():
    got = term.get_text_format(Vte.Format.TEXT)
    got = got[0] if isinstance(got, tuple) else got
    return [line.rstrip() for line in got.split("\n")][:ROWS]


def state():
    adj = term.get_vadjustment()
    return dict(text=text(), cursor=term.get_cursor_position(), history=int(adj.get_value() - adj.get_lower()))


def settle(seconds=4.0):
    """The terminal once it has stopped changing."""
    last, same = None, 0
    end = time.time() + seconds
    while time.time() < end and same < 3:
        pump(90)
        now = state()
        same = same + 1 if now == last else 0
        last = now
    return last


def type_(data):
    term.feed_child(data.encode())


def copied(seconds=3.0):
    end = time.time() + seconds
    while time.time() < end:
        if os.path.exists(copied_file):
            with open(copied_file, encoding="utf-8") as f:
                got = f.read()
            os.remove(copied_file)
            return got
        pump(30)
    return None


def without_corner(lines, like=None):
    """Copy mode shows its position in the history over the top right corner.
    With `like` (the screen before copy mode), the cursor's triangle on the
    line above it gives back the two characters it covers."""
    lines = list(lines)
    if like is not None:
        for i, line in enumerate(lines):
            if "\u25e4" in line:
                was = like[i] if i < len(like) else ""
                lines[i] = "".join((was[k] if k < len(was) else " ") if c in "\u25e5\u25e4" else c
                                   for k, c in enumerate(line)).rstrip()
    return [lines[0][:COLS - 16].rstrip()] + lines[1:]


start = settle()
expect("the shell starts in the terminal", "$", start["text"][0])
type_("printf 'alpha beta\\n한글 테스트 줄\\n'; i=1; while [ $i -le 60 ]; do echo row-$i; i=$((i+1)); done; printf 'tail'\r")
before = settle()
expect("the output is on the screen", "tail$", before["text"][-1])
expect("and VTE keeps a scrollback", True, before["history"] > 30)

# What GNOME Terminal looks at before closing a tab.
expect("at the prompt the terminal's own child is in the foreground", child, os.tcgetpgrp(pty_fd))

type_("\x1bC")
during = settle()
expect("copy mode shows the screen as it was", without_corner(before["text"]), without_corner(during["text"], before["text"]))
expect("with iTerm2's triangle on the line above the cursor", True, "\u25e5\u25e4" in during["text"][-2])
expect("and its place in the history", True, during["text"][0].endswith("]") and "[0/" in during["text"][0])
expect("with the cursor in the same column", before["cursor"][0], during["cursor"][0])

# The line is far above the screen: only the relay's own scrollback has it.
type_("?한글\r")
found = settle()
expect("search scrolls up to the line", True, any(line.startswith("한글 테스트 줄") for line in found["text"]))
type_("V")
settle(1.0)
type_("y")
expect("and it is copied", "한글 테스트 줄\n", copied())
after = settle()
expect("leaving copy mode brings the screen back", before["text"], after["text"])
expect("the cursor back", before["cursor"], after["cursor"])
expect("and leaves the terminal's scrollback as it was", before["history"], after["history"])

type_("\x1bC")
settle(1.5)
type_("\x1b")
again = settle()
expect("in and out again changes nothing", before, again)

type_("\rsleep 1.5\r")
pump(800)
busy = os.tcgetpgrp(pty_fd)
expect("while a program runs the foreground is not the terminal's child", True, busy != child and busy > 0)
settle(4.0)
pump(700)
expect("and afterwards it is again", child, os.tcgetpgrp(pty_fd))

type_("exit 3\r")
end = time.time() + 5
while not exited and time.time() < end:
    pump(50)
expect("the shell's exit code reaches the terminal", [3], [os.waitstatus_to_exitcode(s) for s in exited])
window.destroy()

for failure in failures:
    print(failure, file=sys.stderr)
if failures:
    print(f"FAIL: {len(failures)} of {checks} checks", file=sys.stderr)
    sys.exit(1)
print(f"PASS: copymode under VTE {Vte.get_major_version()}.{Vte.get_minor_version()} ({checks} checks)")
PY
