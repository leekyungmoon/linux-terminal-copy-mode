#!/usr/bin/env bash
# Acceptance tests for copy mode inside tmux: Alt-Shift-C opens copymode in
# a popup without borders laid exactly over the pane (copymode --tmux-open
# and --tmux-view, bound in tmux/copy-mode.conf).
#
# A disposable tmux server on a socket inside a fresh temporary directory,
# with HOME there too, sources the file; a client attached through a
# pseudo-terminal types the keys, and what tmux draws for it is read back
# through copymode's own screen model. copy-command is a stub that writes to
# a file, so the caller's sessions and clipboard are never touched.
#
# Needs tmux 3.3 or later and a built copymode (cargo build --release).

set -uo pipefail

unset TMUX TMUX_PANE TMUX_TMPDIR

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
conf=${repo_root}/tmux/copy-mode.conf
bin=${COPYMODE_BIN:-${repo_root}/target/release/copymode}

for tool in tmux python3; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    printf 'SKIP: %s is not installed\n' "${tool}" >&2
    exit 0
  fi
done
if [[ ! -x ${bin} ]]; then
  printf 'SKIP: %s is not built (cargo build --release)\n' "${bin}" >&2
  exit 0
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/tmux-popup.XXXXXX") || exit 1
sock=${work}/sock

cleanup() {
  # kill-server only with -S, and only for the socket inside this test's dir.
  if [[ -S ${sock} && ${sock} == "${work}"/* ]]; then
    tmux -S "${sock}" kill-server 2>/dev/null
  fi
  rm -rf -- "${work}"
}
trap cleanup EXIT

python3 -I - "${sock}" "${conf}" "${work}" "${bin}" <<'PY'
import fcntl, json, os, pty, re, select, shutil, signal, struct, subprocess, sys, termios, time

sock, conf, work, binary = sys.argv[1:5]
out = os.path.join(work, "copied")
bindir = os.path.join(work, "bin")
os.makedirs(bindir)
os.symlink(binary, os.path.join(bindir, "copymode"))
env = {k: v for k, v in os.environ.items() if not k.startswith(("TMUX", "COPYMODE", "XDG_"))}
env.update(TERM="xterm-256color", HOME=work, XDG_CONFIG_HOME=os.path.join(work, "config"), LC_ALL="C.UTF-8")
env["PATH"] = os.pathsep.join([bindir] + [d for d in env.get("PATH", "/usr/bin:/bin").split(os.pathsep)
                                          if not os.path.exists(os.path.join(d, "copymode"))])
failures, checks = [], 0
ROWS, COLS = 16, 64


def tm(*args, check=True):
    r = subprocess.run(["tmux", "-S", sock, *args], env=env, capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"FAIL: tmux {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout.rstrip("\n")


def expect(label, want, got):
    global checks
    checks += 1
    if want != got:
        failures.append(f"FAIL: {label}\n  expected: {want!r}\n  actual:   {got!r}")


v = subprocess.run(["tmux", "-V"], capture_output=True, text=True).stdout
num = [int(p) for p in "".join(c for c in v.split()[-1] if c.isdigit() or c == ".").split(".") if p][:2] + [0]
if (num[0], num[1]) < (3, 3):
    print(f"SKIP: {v.strip()} has no borderless popups (3.3 or later)", file=sys.stderr)
    sys.exit(0)

# The left pane: something to stay as it is. The right pane, where copy mode
# opens: a history, colours, Korean, a line wider than the pane, short lines.
left = "printf 'LEFT PANE\\nstays as it is\\n'; exec sleep 600"
right = ("i=1; while [ $i -le 30 ]; do echo hist-$i; i=$((i+1)); done; "
         "printf '\\033[1;32mgreen\\033[0m 한글 복사 테스트\\n'; "
         "printf 'abcdefghijklmnopqrstuvwxyz0123456789-ABCDEFGHIJ-end\\n'; "
         "printf 'a longer line of text here\\nab\\nanother long line of text\\n$ '; exec sleep 600")
tm("-f", "/dev/null", "new-session", "-d", "-s", "t", "-x", str(COLS), "-y", str(ROWS - 1), "sh", "-c", left)
tm("set", "-s", "escape-time", "0")
tm("set", "-g", "history-limit", "5000")
tm("source-file", conf)
stub = os.path.join(work, "pbcopy-stub")
with open(stub, "w") as f:
    f.write(f"#!/bin/sh\ncat > '{out}.tmp' && mv '{out}.tmp' '{out}'\n")
os.chmod(stub, 0o755)
tm("set", "-s", "copy-command", stub)
tm("split-window", "-h", "-t", "t", "sh", "-c", right)

pid, fd = pty.fork()
if pid == 0:
    os.execvpe("tmux", ["tmux", "-S", sock, "attach", "-t", "t"], env)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
stream = bytearray()


def drain(seconds):
    seen = b""
    end = time.time() + seconds
    while time.time() < end:
        if select.select([fd], [], [], 0.02)[0]:
            try:
                seen += os.read(fd, 65536)
            except OSError:
                break
    stream.extend(seen)
    return seen


def until(needle, seconds=5.0):
    seen = b""
    end = time.time() + seconds
    while time.time() < end and not re.search(needle, seen):
        seen += drain(0.02)
    return seen


def screen():
    """The client's screen as tmux drew it, through copymode's model."""
    r = subprocess.run([binary, "__model", str(ROWS), str(COLS), "100"], input=f"feed {bytes(stream).hex()}\ndump\n",
                       capture_output=True, text=True)
    return json.loads(r.stdout.strip().split("\n")[-1])


def keys(*seq, settle=0.15):
    seen = b""
    for k in seq:
        os.write(fd, k.encode())
        seen += drain(settle)
    return seen


def copied(wait=2.0):
    end = time.time() + wait
    while time.time() < end:
        if os.path.exists(out):
            with open(out) as f:
                text = f.read()
            os.remove(out)
            return text
        time.sleep(0.05)
    return None


def shapes(seen):
    return [int(n or 0) for n in re.findall(rb"\x1b\[(\d*) q", seen)]


drain(1.0)
pane = tm("display", "-p", "-t", "t", "#{pane_id}")
x0, y0, w, h = (int(n) for n in tm("display", "-p", "-t", pane, "#{pane_left} #{pane_top} #{pane_width} #{pane_height}").split())
ALT_SHIFT_C, ESC = "\x1bC", "\x1b"


def region(rows, indicator=False, like=None):
    """The pane's part of the screen; with `indicator`, without copy mode's
    position indicator ([n/m], as tmux shows it) at the top right; with
    `like` (the pane before), the cursor's triangle on the line above it
    gives back the two characters it covers."""
    got = [row[x0:x0 + w].rstrip() if len(row) > x0 else "" for row in rows[y0:y0 + h]]
    if indicator and got:
        got[0] = re.sub(r"\s*\[\d+/\d+\]$", "", got[0])
    if like is not None:
        for i, line in enumerate(got):
            if "\u25e4" in line:
                was = like[i] if i < len(like) else ""
                got[i] = "".join((was[k] if k < len(was) else " ") if c in "\u25e5\u25e4" else c
                                 for k, c in enumerate(line)).rstrip()
    return got


def cursor():
    d = screen()
    return d["cursor"][0] - y0, d["cursor"][1] - x0


before = screen()["rows"]
start = time.time()
seen = keys(ALT_SHIFT_C, settle=0.0) + until(rb"\x1b\[6 q")
opened_after = time.time() - start
seen += drain(0.3)
expect("Alt-Shift-C opens copymode, not tmux's copy mode", "0", tm("display", "-p", "-t", pane, "#{pane_in_mode}"))
expect("its cursor is a steady bar", 6, (shapes(seen) or [None])[-1])
expect("with iTerm2's triangle on the line above (the glyphs pass through tmux)", True,
       "\u25e5\u25e4".encode() in seen or ("\u25e5".encode() in seen and "\u25e4".encode() in seen))
expect("and the character under it reversed", True, re.search(rb"\x1b\[[0-9;]*\b7m", seen) is not None)
now = screen()["rows"]
expect("the triangle sits over the cursor's left edge", "\u25e5\u25e4", region(now)[h - 2][1:3])
expect("the popup shows the pane exactly where it is", region(before), region(now, indicator=True, like=region(before)))
expect("the other pane is left as it is", [r[:x0 - 1] for r in before[:h]], [r[:x0 - 1] for r in now[:h]])
expect("the cursor starts where the pane's was", (h - 1, 2), cursor())

# Up and down keep the column past the end of a shorter line, as in iTerm2.
keys("k", "$")
col = cursor()[1]
expect("$ goes to just after the text", len("another long line of text"), col)
keys("k")
expect("k keeps that column on the short line above", (h - 3, col), cursor())
keys("k")
expect("and on the line above that", (h - 4, col), cursor())
keys("v", "j")
seen = keys("\x03", settle=0.3)
expect("Ctrl-C copies the selection through tmux's copy-command", "e\nab", copied())
expect("and into tmux's paste buffer, as tmux's own copy does", "e\nab", tm("show-buffer"))
seen += drain(0.5)
expect("the popup closes", region(before), region(screen()["rows"]))
expect("the cursor gets its own shape back", 0, (shapes(seen) or [None])[-1])

# Esc leaves without copying.
keys(ALT_SHIFT_C, settle=0.0)
until(rb"\x1b\[6 q")
keys("k", "v", ESC, settle=0.3)
expect("Esc leaves without copying", None, copied(0.5))
expect("and closes the popup", region(before), region(screen()["rows"]))

# The history, a wrapped line in one piece, Korean.
keys(ALT_SHIFT_C, settle=0.0)
until(rb"\x1b\[6 q")
drain(0.3)  # the history follows what is shown
keys("g", settle=0.3)
expect("g shows the top of the history", "hist-1", region(screen()["rows"], indicator=True)[0])
keys("G", "?xyz0123\r", "0", "v", "j", "$", "y", settle=0.3)
expect("a line wider than the pane is copied in one piece",
       "abcdefghijklmnopqrstuvwxyz0123456789-ABCDEFGHIJ-end", copied())
keys(ALT_SHIFT_C, settle=0.0)
until(rb"\x1b\[6 q")
keys("?복사\r", "v", "e", "y", settle=0.3)
expect("Korean text", "복사", copied())

# With the status line at the top the pane sits one line lower on the
# client; the popup follows it.
tm("set", "-g", "status-position", "top")
drain(0.5)
y0 += 1
before = screen()["rows"]
keys(ALT_SHIFT_C, settle=0.0)
until(rb"\x1b\[6 q")
drain(0.3)
expect("with the status line at the top, the popup still lies over the pane",
       region(before), region(screen()["rows"], indicator=True, like=region(before)))
keys(ESC, settle=0.3)
tm("set", "-g", "status-position", "bottom")
drain(0.3)
y0 -= 1

# Without copymode: tmux's own copy mode.
os.rename(os.path.join(bindir, "copymode"), os.path.join(bindir, "copymode.off"))
keys(ALT_SHIFT_C, settle=0.4)
expect("without copymode, Alt-Shift-C opens tmux's copy mode", "1", tm("display", "-p", "-t", pane, "#{pane_in_mode}"))
keys("q")
os.rename(os.path.join(bindir, "copymode.off"), os.path.join(bindir, "copymode"))

os.kill(pid, signal.SIGTERM)
os.waitpid(pid, 0)

for failure in failures:
    print(failure, file=sys.stderr)
if failures:
    print(f"FAIL: {len(failures)} of {checks} checks", file=sys.stderr)
    sys.exit(1)
print(f"PASS: copy mode in a tmux popup ({checks} checks; opened in {opened_after * 1000:.0f} ms)")
PY
