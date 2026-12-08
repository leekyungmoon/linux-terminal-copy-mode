#!/usr/bin/env bash
# Acceptance tests for copymode, the relay that gives any terminal a
# keyboard copy mode.
#
# The relay runs under a pseudo-terminal whose other end this test holds, so
# the test is the terminal: it types keys and reads every byte the relay
# sends. Where what matters is the picture on the screen, the relay runs in
# a pane of a disposable tmux server instead and tmux is the terminal.
# Copies go to a stub command that writes to a file, never to the caller's
# clipboard, and nothing outside a fresh temporary directory is touched.

set -uo pipefail

unset TMUX TMUX_PANE TMUX_TMPDIR COPYMODE_TTY COPYMODE_DISABLE

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${COPYMODE_BIN:-${repo_root}/target/release/copymode}

if [[ ! -x ${bin} ]]; then
  printf 'SKIP: %s is not built (cargo build --release)\n' "${bin}" >&2
  exit 0
fi
for tool in python3 tmux less; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    printf 'SKIP: %s is not installed\n' "${tool}" >&2
    exit 0
  fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/copymode-relay.XXXXXX") || exit 1
sock=${work}/tmux.sock

cleanup() {
  # kill-server only with -S, and only for the socket inside this test's dir.
  if [[ -S ${sock} && ${sock} == "${work}"/* ]]; then
    tmux -S "${sock}" kill-server 2>/dev/null
  fi
  rm -rf -- "${work}"
}
trap cleanup EXIT

python3 -I - "${bin}" "${work}" "${repo_root}" <<'PY'
import fcntl, os, pty, re, select, shutil, signal, struct, subprocess, sys, termios, time

binary, work, repo = sys.argv[1:4]
sock = os.path.join(work, "tmux.sock")
copied_file = os.path.join(work, "copied")
failures, checks = [], 0

ENV = {k: v for k, v in os.environ.items() if not k.startswith(("TMUX", "COPYMODE", "LESS"))}
ENV.update(
    TERM="xterm-256color",
    PS1="$ ",
    ENV="",
    HOME=work,
    XDG_CONFIG_HOME=os.path.join(work, "config"),
    COPYMODE_COPY_COMMAND=f"cat > '{copied_file}.tmp' && mv '{copied_file}.tmp' '{copied_file}'",
)

ALT_SHIFT_C, ALT_C, ESC = b"\x1bC", b"\x1bc", b"\x1b"
ENTER_ALT, LEAVE_ALT = b"\x1b[?1049h", b"\x1b[?1049l"


def expect(label, want, got):
    global checks
    checks += 1
    if want != got:
        failures.append(f"FAIL: {label}\n  expected: {want!r}\n  actual:   {got!r}")


def expect_in(label, needle, haystack):
    global checks
    checks += 1
    if needle not in haystack:
        failures.append(f"FAIL: {label}\n  missing: {needle!r}\n  in:      {haystack[-400:]!r}")


def expect_not_in(label, needle, haystack):
    global checks
    checks += 1
    if needle in haystack:
        failures.append(f"FAIL: {label}\n  unexpected: {needle!r}\n  in:         {haystack[-400:]!r}")


class Term:
    """This test as the terminal of a command."""

    def __init__(self, argv, rows=24, cols=80, answer=True, env=None):
        self.answer = answer
        self.log = b""
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvpe(argv[0], argv, env or ENV)
        self.resize(rows, cols)

    def resize(self, rows, cols):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def read(self, seconds=0.25):
        """What arrives within `seconds`. A terminal answers a cursor query."""
        seen = b""
        end = time.time() + seconds
        while time.time() < end:
            if select.select([self.fd], [], [], 0.01)[0]:
                try:
                    data = os.read(self.fd, 1 << 16)
                except OSError:
                    break
                if not data:
                    break
                if self.answer and b"\x1b[6n" in data:
                    os.write(self.fd, b"\x1b[1;1R")
                seen += data
        self.log += seen
        return seen

    def until(self, needle, seconds=5.0):
        """Read until `needle` has arrived; everything read so far."""
        seen = b""
        end = time.time() + seconds
        while needle not in seen and time.time() < end:
            seen += self.read(0.03)
        return seen

    def type(self, data, settle=0.2):
        os.write(self.fd, data)
        return self.read(settle)

    def foreground(self):
        return os.tcgetpgrp(self.fd)

    def wait(self, seconds=5.0):
        end = time.time() + seconds
        while time.time() < end:
            self.read(0.02)
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                return os.waitstatus_to_exitcode(status)
        return None

    def close(self):
        try:
            os.close(self.fd)
        except OSError:
            pass
        try:
            os.kill(self.pid, signal.SIGKILL)
            os.waitpid(self.pid, 0)
        except (ProcessLookupError, ChildProcessError):
            pass


def relay(command, **kw):
    return Term([binary, "--"] + command, **kw)


def copied(seconds=3.0):
    end = time.time() + seconds
    while time.time() < end:
        if os.path.exists(copied_file):
            with open(copied_file, encoding="utf-8") as f:
                text = f.read()
            os.remove(copied_file)
            return text
        time.sleep(0.02)
    return None


def shell(script, **kw):
    """The relay around `sh -c script`, after the script's first output."""
    t = relay(["/bin/sh", "-c", script], **kw)
    return t


# --- what the relay passes on is what the child wrote ------------------------

stream = os.path.join(work, "stream")
with open(stream, "wb") as f:
    chunk = bytes(range(256)) + "한글 😀 é \x1b[1;31mred\x1b[0m \x1b]0;title\x07 tab\tend\r\n".encode()
    f.write(chunk * 2500)  # about 800 kB
direct = Term(["/bin/sh", "-c", f"stty raw; cat '{stream}'"])
direct_code = direct.wait(20)
via = relay(["/bin/sh", "-c", f"stty raw; cat '{stream}'"])
via_code = via.wait(20)
expect("direct run ends", 0, direct_code)
expect("relayed run ends with the same code", 0, via_code)
expect("the relay first asks the terminal where its cursor is", True, via.log.startswith(b"\x1b[6n"))
expect("after that, every byte is the child's, unchanged", True, via.log[len(b"\x1b[6n"):] == direct.log)
expect("and nothing is lost", len(direct.log), len(via.log) - len(b"\x1b[6n"))
direct.close()
via.close()

# Cooked mode (the usual one): the kernel turns LF into CR LF either way.
direct = Term(["/bin/sh", "-c", "printf 'a\\nb\\n한글\\n'"])
direct.wait(5)
via = relay(["/bin/sh", "-c", "printf 'a\\nb\\n한글\\n'"])
via.wait(5)
expect("cooked output is the same too", direct.log, via.log[len(b"\x1b[6n"):])
direct.close()
via.close()

# --- exit codes, signals, no terminal ---------------------------------------------

t = relay(["/bin/sh", "-c", "exit 7"])
expect("the child's exit code is the relay's", 7, t.wait())
t.close()
t = relay(["/bin/sh", "-c", "kill -TERM $$"])
expect("a child ended by a signal gives 128 + signal", 128 + signal.SIGTERM, t.wait())
t.close()
r = subprocess.run([binary, "--", "/bin/sh", "-c", "echo plain; [ -t 0 ] || echo notty; exit 3"],
                   stdin=subprocess.DEVNULL, capture_output=True, text=True, env=ENV)
expect("without a terminal the command simply runs", ("plain\nnotty\n", 3), (r.stdout, r.returncode))
r = subprocess.run([binary, "--version"], capture_output=True, text=True, env=ENV)
expect("--version", True, r.stdout.startswith("copymode "))

t = relay(["/bin/sh", "-c", "trap 'echo GOT-INT' INT; echo ready; sleep 5; echo done"])
t.until(b"ready")
out = t.type(b"\x03", 0.6)
expect_in("Ctrl-C reaches the child as SIGINT", b"GOT-INT", out + t.read(0.3))
t.close()

# --- entering and leaving ---------------------------------------------------------

t = relay(["/bin/sh"])
t.until(b"$ ")
t.type(b"printf 'alpha beta\\ngamma delta\\n'\r")
t.until(b"gamma delta\r\n$ ")
seen = t.type(ALT_SHIFT_C, 0.4)
expect_in("Alt-Shift-C switches to the alternate screen", ENTER_ALT, seen)
# iTerm2's copy mode cursor as cells can draw it: its triangle on the line
# above (the terminal draws the glyphs filling the cells), pointing down at
# the left edge of the character, the terminal's bar on that edge, and the
# character in reverse video. Here the cursor is just after "$ ", under
# "gamma delta".
expect_in("the copy mode cursor is a steady bar", b"\x1b[6 q", seen)
expect_in("in the terminal's own colour", b"\x1b]112\x07", seen)
expect_in("iTerm2's triangle on the line above", "g\u25e5\x1b[3G\u25e4\x1b[4Gma delta".encode(), seen)
expect_in("and the character under the cursor reversed", b"$ \x1b[0;7m ", seen)
expect_in("copy mode shows the text", b"alpha beta", seen)
expect_in("and where it is in the history", b"[0/0]", seen)
expect("the child was not sent the key", b"", t.type(b"", 0.1))
seen = t.type(ALT_SHIFT_C, 0.4)
expect_in("Alt-Shift-C again leaves", LEAVE_ALT, seen)
expect_in("leaving resets the cursor colour", b"\x1b]112\x07", seen)
expect_in("leaving gives the terminal's own cursor back", b"\x1b[0 q", seen)
t.type(ALT_SHIFT_C, 0.3)
seen = t.type(b"v", 0.3)
expect_in("selecting turns the cursor light blue, as in iTerm2", b"\x1b]12;#c1deff\x07", seen)
expect_in("the triangle too", "\x1b[0;38;2;193;222;255m\u25e5".encode(), seen)
expect_in("and the character under it", b"\x1b[0;38;2;0;0;0;48;2;193;222;255m", seen)
seen = t.type(b"v", 0.3)
expect_in("dropping the selection gives the cursor its colour back", b"\x1b]112\x07", seen)
t.type(ESC, 0.3)
for name, key in (("Esc", ESC), ("q", b"q"), ("Ctrl-C", b"\x03"), ("Ctrl-G", b"\x07")):
    t.type(ALT_SHIFT_C, 0.3)
    expect_in(f"{name} leaves copy mode", LEAVE_ALT, t.type(key, 0.4))
out = t.type(b"echo still-here\r", 0.4)
expect_in("the shell carries on afterwards", b"still-here", out)

t.close()

# --- copying ---------------------------------------------------------------------

# The screen: the command, "alpha beta", "gamma delta", the prompt.
t = relay(["/bin/sh"])
t.until(b"$ ")
t.type(b"printf 'alpha beta\\ngamma delta\\n'\r")
t.until(b"gamma delta\r\n$ ")
t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0v$", 0.2)
seen = t.type(b"y", 0.4)
expect("y copies the selection", "alpha beta", copied())
expect_in("y leaves copy mode", LEAVE_ALT, seen)

t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0wvjhh", 0.2)
seen = t.type(ALT_C, 0.4)
expect("Alt-C copies the selection, across lines", "beta\ngamma", copied())
expect_in("Alt-C leaves copy mode", LEAVE_ALT, seen)

t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0Vj", 0.2)
t.type(b"\x0b", 0.4)
expect("C-k copies; whole lines come with their newline, as in tmux", "alpha beta\ngamma delta\n", copied())

t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0\x16jllll", 0.2)
t.type(b"y", 0.4)
expect("a block", "alpha\ngamma", copied())

t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0v", 0.2)
t.type(b" ", 0.2)
seen = t.type(b"y", 0.4)
expect("a selection dropped with Space copies nothing", None, copied(0.4))
expect_in("y without a selection just leaves", LEAVE_ALT, seen)

t.type(ALT_SHIFT_C, 0.3)
t.type(b"kk0v$", 0.2)
seen = t.type(b"\x03", 0.4)
expect("Ctrl-C copies the selection too", "alpha beta", copied())
expect_in("Ctrl-C leaves copy mode", LEAVE_ALT, seen)
expect_not_in("and is not sent to the shell", b"^C", seen + t.read(0.2))

# Up and down keep the column, as in iTerm2, also past the end of a shorter
# line: from the end of "gamma delta" (column 12) up to "alpha beta".
t.type(ALT_SHIFT_C, 0.3)
t.type(b"k$", 0.2)
seen = t.type(b"k", 0.3)
expect_in("k keeps the column past the end of a shorter line", b"\x1b[2;12H", seen)
seen = t.type(b"j", 0.3)
expect_in("and j comes back to it", b"\x1b[3;12H", seen)
t.type(ESC, 0.3)
t.close()

# A line longer than the terminal is wide comes back as one line.
t = relay(["/bin/sh"], rows=10, cols=20)
t.until(b"$ ")
long_line = "0123456789abcdefghijKLMNOPQRSTUVWXYZ-the-end"
t.type(f"echo {long_line}\r".encode())
t.until(b"the-end\r\n$ ")
t.type(ALT_SHIFT_C, 0.3)
t.type(b"kkk0vjj$", 0.2)
t.type(b"y", 0.4)
expect("a wrapped line is copied without line breaks", long_line, copied())
t.close()

# Korean: two columns a character, selected whole.
t = relay(["/bin/sh"], rows=10, cols=40)
t.until(b"$ ")
t.type("printf '한글 복사 테스트 abc\\n'\r".encode())
t.until("테스트 abc\r\n$ ".encode())
t.type(ALT_SHIFT_C, 0.3)
t.type(b"k0v$", 0.2)
t.type(b"y", 0.4)
expect("Korean text", "한글 복사 테스트 abc", copied())
t.type(ALT_SHIFT_C, 0.3)
t.type(b"k0wvl", 0.2)
t.type(b"y", 0.4)
expect("l moves by whole characters", "복사", copied())
t.type(ALT_SHIFT_C, 0.3)
t.type("/테스트\r".encode(), 0.3)
t.type(b"ve", 0.2)
t.type(b"y", 0.4)
expect("searching for Korean text", "테스트", copied())
t.close()

# --- prompts ([ and ]) -------------------------------------------------------------

script = ("printf '\\033]133;A\\007PROMPT one\\nout 1\\nout 2\\n\\033]133;A\\007PROMPT two\\nout 3\\n"
          "\\033]133;A\\007PROMPT three '; cat")
t = relay(["/bin/sh", "-c", script], rows=12, cols=40)
t.until(b"PROMPT three ")
t.type(ALT_SHIFT_C, 0.3)
t.type(b"[", 0.2)
t.type(b"V", 0.2)
t.type(b"y", 0.4)
expect("[ goes to the previous prompt", "PROMPT two\n", copied())
t.type(ALT_SHIFT_C, 0.3)
t.type(b"[[V", 0.2)
t.type(b"y", 0.4)
expect("[ twice goes one prompt further", "PROMPT one\n", copied())
t.type(ALT_SHIFT_C, 0.3)
t.type(b"[[]V", 0.2)
t.type(b"y", 0.4)
expect("] comes back down", "PROMPT two\n", copied())
t.close()

# --- the scrollback ---------------------------------------------------------------

t = relay(["/bin/sh", "-c", "i=1; while [ $i -le 300 ]; do echo line-$i; i=$((i+1)); done; cat"], rows=10, cols=40)
t.until(b"line-300\r\n")
seen = t.type(ALT_SHIFT_C, 0.4)
expect_in("the history size is shown", b"[0/291]", seen)
seen = t.type(b"g", 0.3)
expect_in("g goes to the top of the history", b"\x1b[1;1H\x1b[0;7ml\x1b[0mine-1 ", seen)
expect_in("and shows how far up that is", b"[291/291]", seen)
t.type(b"V", 0.2)
t.type(b"y", 0.4)
expect("and the first line can be copied", "line-1\n", copied())
t.type(ALT_SHIFT_C, 0.3)
t.type(b"?line-150\r", 0.3)
t.type(b"V", 0.2)
t.type(b"y", 0.4)
expect("search finds a line far up", "line-150\n", copied())
t.close()

# --- output during copy mode waits ------------------------------------------------

t = relay(["/bin/sh", "-c", "echo first; sleep 0.6; echo LATE; cat"])
t.until(b"first\r\n")
t.type(ALT_SHIFT_C, 0.2)
seen = t.read(1.0)
expect_not_in("what the child writes during copy mode is held back", b"LATE", seen)
seen = t.type(ESC, 0.5)
expect_in("and follows once copy mode is left", LEAVE_ALT, seen)
expect("right after the screen is back", True, seen.index(b"LATE") > seen.index(LEAVE_ALT) if b"LATE" in seen else False)
t.close()

# --- keys that are not the copy mode key ------------------------------------------

t = relay(["/bin/sh", "-c", "stty -echo; cat -v"])
t.read(0.4)
seen = t.type(b"\x1b[200~paste \x1bC inside\x1b[201~\r", 0.4)
expect_in("ESC C inside a bracketed paste goes to the child", b"paste ^[C inside", seen)
expect_not_in("and does not start copy mode", ENTER_ALT, seen)
t.type(b"\x1b", 0.15)
seen = t.type(b"C\r", 0.4)
expect_in("Esc then C typed apart are two keys for the child", b"^[C", seen)
expect_not_in("not the copy mode key", ENTER_ALT, seen)
seen = t.type(b"\x1bc\x1b[A\r", 0.4)
expect_in("other Alt keys and arrows pass through", b"^[c^[[A", seen)
t.close()

# The key as enhanced keyboard protocols send it.
for name, key in (("kitty protocol", b"\x1b[99;4u"), ("kitty, shifted key", b"\x1b[99:67;4u"),
                  ("modifyOtherKeys", b"\x1b[27;4;67~")):
    t = relay(["/bin/sh", "-c", "echo up; cat"])
    t.until(b"up\r\n")
    expect_in(f"Alt-Shift-C as {name}", ENTER_ALT, t.type(key, 0.4))
    t.close()

# A terminal slow to answer the cursor query: the answer is not typed into
# the child.
t = relay(["/bin/sh", "-c", "stty -echo; cat -v"], answer=False)
t.read(0.5)
seen = t.type(b"\x1b[5;1R", 0.3) + t.type(b"x\r", 0.4)
expect_not_in("a late answer to the relay's query is swallowed", b"^[[5;1R", seen)
expect_in("and typing goes on", b"x", seen)
t.close()

# --- a failure inside the relay does not take the shell with it -----------------------

fault_env = dict(ENV, COPYMODE_TEST_FAULT="FAULT-NOW", XDG_STATE_HOME=os.path.join(work, "state"))
t = relay(["/bin/sh", "-c", "stty -echo; echo before; read x; echo FAULT-NOW; echo after; cat -v; exit 5"], env=fault_env)
t.until(b"before\r\n")
seen = t.type(b"\r", 0.6)
expect_in("output goes on after the screen model fails", b"FAULT-NOW\r\nafter\r\n", seen)
expect_not_in("and nothing about it is printed on the terminal", b"panicked", t.log)
seen = t.type(ALT_SHIFT_C + b"\r", 0.5)
expect_in("copy mode is off from then on: the key goes to the child", b"^[C", seen)
expect_not_in("the terminal is left alone", ENTER_ALT, seen)
t.type(b"\x04", 0.1)
expect("the child ends as usual", 5, t.wait())
t.close()
with open(os.path.join(work, "state", "copymode", "failures.log"), encoding="utf-8") as f:
    expect_in("the failure is noted in a file", "fault requested", f.read())

# A failure while copy mode is showing: the screen comes back.
t = relay(["/bin/sh", "-c", "stty -echo; echo before; (sleep 0.7; echo FAULT-NOW) & cat -v"], env=fault_env)
t.until(b"before\r\n")
t.type(ALT_SHIFT_C, 0.3)
t.read(0.8)
seen = t.type(ESC, 0.6)
expect_in("leaving copy mode still restores the screen", LEAVE_ALT, seen)
expect_in("and the held output follows", b"FAULT-NOW", seen)
seen = t.type(b"typed\r", 0.4)
expect_in("the shell is still there", b"typed", seen)
t.close()

# --- the child's own terminal modes come back --------------------------------------

t = relay(["/bin/sh", "-c", "printf '\\033[?1000h\\033[?1006h\\033[?2004h\\033[?25l\\033[5 q\\033]12;red\\007ready'; cat"])
t.until(b"ready")
seen = t.type(ALT_SHIFT_C, 0.4)
expect_in("mouse reporting is off during copy mode", b"\x1b[?1000l\x1b[?1006l", seen)
expect_in("the cursor is shown during copy mode", b"\x1b[?25h", seen)
seen = t.type(ESC, 0.4)
expect_in("the child's cursor colour comes back", b"\x1b]12;red\x07", seen)
expect_in("the child's cursor shape comes back", b"\x1b[5 q", seen)
expect_in("the cursor is hidden again", b"\x1b[?25l", seen)
expect_in("mouse reporting is back on", b"\x1b[?1000h\x1b[?1006h", seen)
expect_not_in("bracketed paste, on before, is left on", b"\x1b[?2004l", seen)
t.close()

# --- the window size ---------------------------------------------------------------

t = relay(["/bin/sh", "-c", "trap 'stty size' WINCH; stty size; while :; do sleep 0.1; done"], rows=24, cols=80)
t.until(b"24 80")
t.resize(30, 100)
expect_in("a new size reaches the child with SIGWINCH", b"30 100", t.until(b"30 100", 3))
t.type(ALT_SHIFT_C, 0.3)
t.resize(12, 50)
seen = t.read(0.5)
expect_in("copy mode is drawn again after a resize", b"\x1b[2J", seen)
seen = t.type(ESC, 0.6)
expect_in("and the child learns the size it missed", b"12 50", seen + t.read(0.5))
t.close()

# --- tmux in the foreground keeps the key -------------------------------------------

fake = os.path.join(work, "bin")
os.makedirs(fake)
with open(os.path.join(fake, "tmux"), "w") as f:
    f.write("#!/bin/sh\nstty -echo\necho fake-tmux-up\ncat -v\n")
os.chmod(os.path.join(fake, "tmux"), 0o755)
# A process named tmux that is not a shell script's interpreter: the name the
# relay sees is the program's.
shutil.copy("/bin/cat", os.path.join(fake, "tmux: client"))
t = relay(["/bin/sh", "-c", f"stty -echo; echo up; exec '{fake}/tmux: client' -v"])
t.until(b"up\r\n")
seen = t.type(ALT_SHIFT_C + b"\r", 0.5)
expect_in("with tmux in the foreground the key goes through", b"^[C", seen)
expect_not_in("and the relay stays out of it", ENTER_ALT, seen)
t.close()

# The real thing: tmux inside the relay, with the tmux half of this repository,
# which opens copymode (this build, found on PATH; HOME has none) in a popup
# over the pane.
inner = os.path.join(work, "inner.sock")
conf = os.path.join(work, "inner.conf")
with open(conf, "w") as f:
    f.write("set -s escape-time 0\nsource-file '%s/tmux/copy-mode.conf'\nset -s copy-command \"%s\"\n"
            % (repo, ENV["COPYMODE_COPY_COMMAND"]))
inner_bin = os.path.join(work, "inner-bin")
os.makedirs(os.path.join(work, "inner-home"), exist_ok=True)
os.makedirs(inner_bin, exist_ok=True)
os.symlink(binary, os.path.join(inner_bin, "copymode"))
inner_env = dict(ENV, HOME=os.path.join(work, "inner-home"),
                 PATH=os.pathsep.join([inner_bin] + [d for d in ENV.get("PATH", "/usr/bin:/bin").split(os.pathsep)
                                                     if not os.path.exists(os.path.join(d, "copymode"))]))
t = relay(["tmux", "-S", inner, "-f", conf, "new-session", "-s", "in", "sh", "-c", "echo inside-tmux; exec cat"],
          rows=12, cols=60, env=inner_env)
t.until(b"inside-tmux")
t.read(0.5)


def inner_tmux(*args):
    return subprocess.run(["tmux", "-S", inner, *args], capture_output=True, text=True, env=ENV).stdout.strip()


seen = t.type(ALT_SHIFT_C, 0.8)
expect_in("inside the relay, Alt-Shift-C reaches tmux, which opens copymode over the pane", b"\x1b[6 q", seen)
expect("not tmux's own copy mode", "0", inner_tmux("display", "-p", "-t", "in", "#{pane_in_mode}"))
# One key at a time: tmux takes keys that arrive in a burst for a paste.
for key in (b"g", b"0", b"v", b"$"):
    t.type(key, 0.15)
t.type(b"y", 0.5)
expect("and copies", "inside-tmux", (copied() or "").rstrip("\n"))
inner_tmux("kill-server")
t.close()

# --- what the terminal is told about a running program ------------------------------

t = relay(["/bin/sh"])
t.until(b"$ ")
t.read(0.6)
expect("at the prompt the relay itself is in the foreground", t.pid, t.foreground())
t.type(b"sleep 1.5\r", 0.9)
busy = t.foreground()
expect("while a program runs, another process group is", True, busy != t.pid and busy > 0)
t.until(b"$ ", 4)
t.read(0.7)
expect("and at the next prompt the relay is again", t.pid, t.foreground())

# Closing the terminal ends the relay and hangs up the shell.
t.type(b"echo $$\r", 0.4)
shell_pid = int(re.findall(rb"\r\n(\d+)\r\n", t.log)[-1])
relay_pid = t.pid
os.close(t.fd)
deadline = time.time() + 5
gone = False
while time.time() < deadline and not gone:
    try:
        os.kill(shell_pid, 0)
        time.sleep(0.05)
    except ProcessLookupError:
        gone = True
expect("closing the terminal hangs up the shell", True, gone)
end = time.time() + 5
status = None
while time.time() < end and status is None:
    pid, st = os.waitpid(relay_pid, os.WNOHANG)
    status = os.waitstatus_to_exitcode(st) if pid else None
    time.sleep(0.02)
expect("and the relay ends", True, status is not None)
left = subprocess.run(["pgrep", "-f", f"^{re.escape(binary)} -- /bin/sh$"], capture_output=True, text=True).stdout.split()
expect("leaving no process behind", [], left)

# --- the picture on the screen (tmux as the terminal) -------------------------------


def tm(*args):
    r = subprocess.run(["tmux", "-S", sock, *args], capture_output=True, text=True, env=ENV)
    if r.returncode != 0:
        sys.exit(f"FAIL: tmux {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout.rstrip("\n")


def screen(pane="t"):
    return tm("capture-pane", "-p", "-t", pane)


def cursor(pane="t"):
    return tm("display", "-p", "-t", pane, "#{cursor_x},#{cursor_y}")


def settle(pane="t", seconds=3.0):
    """The screen once it has stopped changing."""
    last, same = None, 0
    end = time.time() + seconds
    while time.time() < end and same < 3:
        time.sleep(0.08)
        now = (screen(pane), cursor(pane))
        same = same + 1 if now == last else 0
        last = now
    return last


def keys(data, pane="t"):
    tm("send-keys", "-t", pane, "-l", data)


env_args = [f"{k}={v}" for k, v in ENV.items() if k in ("PS1", "ENV", "HOME", "XDG_CONFIG_HOME", "COPYMODE_COPY_COMMAND", "TERM")]
tm("-f", "/dev/null", "new-session", "-d", "-s", "t", "-x", "70", "-y", "20",
   "env", *env_args, binary, "--", "/bin/sh")
tm("set", "-s", "escape-time", "0")
time.sleep(0.5)
keys("printf '\\033[1;32mgreen\\033[0m plain\\n한글 줄\\n'; printf 'no newline'\r")
before = settle()
expect_in("the shell runs in the pane", "no newline$", before[0])
keys("\x1bC")
during = settle()


def strip(text, like=None):
    """A screen without the top right corner, where copy mode shows the
    position in the history over whatever is there. With `like` (the screen
    before copy mode), the cursor's triangle on the line above it gives the
    two characters it covers back."""
    lines = text.split("\n")
    if like is not None:
        old = like.split("\n")
        for i, line in enumerate(lines):
            if "\u25e4" in line:
                was = old[i] if i < len(old) else ""
                lines[i] = "".join((was[k] if k < len(was) else " ") if c in "\u25e5\u25e4" else c
                                   for k, c in enumerate(line))
    return "\n".join([lines[0][:55].rstrip()] + [line.rstrip() for line in lines[1:]])


expect_in("copy mode shows its position in the corner", "[0/0]", during[0].split("\n")[0])
expect("entering copy mode shows the same picture", strip(before[0]), strip(during[0], before[0]))
expect_in("with iTerm2's triangle over the cursor's left edge", "\u25e5\u25e4", during[0])
expect("with the cursor where it was", before[1], during[1])
expect("the terminal is on its alternate screen", "1", tm("display", "-p", "-t", "t", "#{alternate_on}"))
keys("kkgG")
keys("\x1b")
after = settle()
expect("leaving brings the screen back exactly", before, after)
expect("and the terminal is off the alternate screen", "0", tm("display", "-p", "-t", "t", "#{alternate_on}"))

# A full-screen program on the alternate screen: less.
doc = os.path.join(work, "doc.txt")
with open(doc, "w") as f:
    f.write("".join(f"document line {i} 한글\n" for i in range(1, 200)))
keys(f"less '{doc}'\r")
settle()
keys("jjj")
before = settle()
expect_in("less shows the document", "document line 4 ", before[0])
keys("\x1bC")
during = settle()
expect("copy mode over less shows its screen", strip(before[0]), strip(during[0], before[0]))
keys("gjV")
keys("y")
after = settle()
expect("a line of the less screen can be copied", "document line 5 한글\n", copied())
expect("and less has its screen back", before[0], after[0])
expect("with its cursor", before[1], after[1])
keys("j")
moved = settle()
expect_in("less carries on from there", "document line 5 ", moved[0].split("\n")[0])
keys("q")
back = settle()
expect_in("after less the shell screen is back", "no newline$", back[0])
tm("kill-server")

for failure in failures:
    print(failure, file=sys.stderr)
if failures:
    print(f"FAIL: {len(failures)} of {checks} checks", file=sys.stderr)
    sys.exit(1)
print(f"PASS: copymode relay ({checks} checks)")
PY
