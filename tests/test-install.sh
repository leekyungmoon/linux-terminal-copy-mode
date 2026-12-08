#!/usr/bin/env bash
# install.sh and uninstall.sh in an empty home directory: install, use,
# install again, uninstall.
#
# HOME is a fresh temporary directory, so the caller's files are never
# touched. "Use" means what a terminal does: start an interactive zsh and
# bash on a pseudo-terminal, find them wrapped by the relay, and copy a line
# with Alt-Shift-C (to a stub command, not the caller's clipboard).

set -uo pipefail

unset TMUX TMUX_PANE TMUX_TMPDIR COPYMODE_TTY COPYMODE_DISABLE COPYMODE_BIN COPYMODE_FORCE
unset SSH_CONNECTION SSH_TTY XDG_DATA_HOME XDG_CONFIG_HOME ZDOTDIR

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${COPYMODE_BIN_BUILT:-${repo_root}/target/release/copymode}

if [[ ! -x ${bin} ]]; then
  printf 'SKIP: %s is not built (cargo build --release)\n' "${bin}" >&2
  exit 0
fi
for tool in python3 zsh bash; do
  if ! command -v "${tool}" >/dev/null 2>&1; then
    printf 'SKIP: %s is not installed\n' "${tool}" >&2
    exit 0
  fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/copymode-install.XXXXXX") || exit 1
trap 'rm -rf -- "${work}"' EXIT

python3 -I - "${bin}" "${work}" "${repo_root}" <<'PY'
import fcntl, hashlib, os, pty, select, struct, subprocess, sys, termios, time

binary, work, repo = sys.argv[1:4]
home = os.path.join(work, "home")
os.makedirs(home)
copied_file = os.path.join(work, "copied")
failures, checks = [], 0

env = {k: v for k, v in os.environ.items()
       if not k.startswith(("TMUX", "COPYMODE", "SSH_", "XDG_", "ZDOTDIR", "LESS"))}
env.update(HOME=home, TERM="xterm-256color", SHELL="/bin/sh",
           COPYMODE_COPY_COMMAND=f"cat > '{copied_file}.tmp' && mv '{copied_file}.tmp' '{copied_file}'")
# The display is not needed here and a clipboard tool must not be reached.
env.pop("WAYLAND_DISPLAY", None)
env.pop("DISPLAY", None)


def expect(label, want, got):
    global checks
    checks += 1
    if want != got:
        failures.append(f"FAIL: {label}\n  expected: {want!r}\n  actual:   {got!r}")


def run(*argv):
    return subprocess.run(argv, capture_output=True, text=True, env=env, cwd=work)


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def tree():
    """Every file under the home directory with a digest of its contents."""
    found = {}
    for root, _dirs, files in os.walk(home):
        for name in files:
            path = os.path.join(root, name)
            with open(path, "rb") as f:
                found[os.path.relpath(path, home)] = hashlib.sha256(f.read()).hexdigest()
    return found


class Shell:
    """An interactive shell on a pseudo-terminal, as a terminal starts it."""

    def __init__(self, argv):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(home)
            os.execvpe(argv[0], argv, env)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
        self.log = b""

    def read(self, seconds):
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
                if b"\x1b[6n" in data:
                    os.write(self.fd, b"\x1b[1;1R")
                seen += data
        self.log += seen
        return seen

    def until(self, needle, seconds=8.0):
        seen = b""
        end = time.time() + seconds
        while needle not in seen and time.time() < end:
            seen += self.read(0.03)
        return seen

    def type(self, data, settle=0.3):
        os.write(self.fd, data)
        return self.read(settle)

    def close(self):
        try:
            os.close(self.fd)
        except OSError:
            pass
        end = time.time() + 3
        while time.time() < end:
            try:
                if os.waitpid(self.pid, os.WNOHANG)[0]:
                    return
            except ChildProcessError:
                return
            time.sleep(0.02)


def copied(seconds=3.0):
    end = time.time() + seconds
    while time.time() < end:
        if os.path.exists(copied_file):
            text = read(copied_file)
            os.remove(copied_file)
            return text
        time.sleep(0.02)
    return None


def use(name, argv):
    """Start the shell; say whether the relay is around it and copying works."""
    sh = Shell(argv)
    sh.until(b"READY> ")
    sh.type(b"echo tty=$COPYMODE_TTY=\r", 0.5)
    wrapped = b"tty=/dev/pts/" in sh.log
    sh.type(b"echo copy-this-line\r", 0.5)
    seen = sh.type(b"\x1bC", 0.5)
    in_copy_mode = b"\x1b[?1049h" in seen
    text = None
    if in_copy_mode:
        sh.type(b"k0v$", 0.3)
        sh.type(b"y", 0.5)
        text = copied()
    sh.type(b"exit\r", 0.3)
    sh.close()
    return wrapped, in_copy_mode, text


# The home directory as a user has it: start-up files with their own content.
zshenv, zshrc, bashrc = (os.path.join(home, name) for name in (".zshenv", ".zshrc", ".bashrc"))
tmuxconf = os.path.join(home, ".tmux.conf")
original = {
    zshenv: "# my zshenv\nexport MY_ENV=1\n",
    zshrc: "# my zshrc\nPS1='READY> '\nunsetopt zle 2>/dev/null\n",
    bashrc: "# my bashrc\nPS1='READY> '\n",
    tmuxconf: "# my tmux.conf\nset -g mouse on\n",
}
for path, text in original.items():
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)

expect("before installing, zsh is not wrapped", (False, False, None), use("zsh", ["zsh", "-i"]))


def looks(argv):
    """What a shell can see of how it was started."""
    sh = Shell(argv)
    sh.until(b"READY> ")
    sh.type(b"echo level=$SHLVL env=$MY_ENV tty=$(tty | sed 's/[0-9]*$//') term=$TERM\r", 0.6)
    line = [l for l in sh.log.split(b"\r\n") if l.startswith(b"level=")]
    sh.type(b"exit\r", 0.3)
    sh.close()
    return line[-1].decode() if line else None


plain_zsh, plain_bash = looks(["zsh", "-i"]), looks(["bash", "-i"])

# --- install -----------------------------------------------------------------

r = run("sh", os.path.join(repo, "install.sh"), "--binary", binary)
expect("install.sh succeeds", (0, ""), (r.returncode, r.stderr))
data = os.path.join(home, ".local/share/linux-terminal-copy-mode")
expect("the relay is in ~/.local/bin", True, os.access(os.path.join(home, ".local/bin/copymode"), os.X_OK))
for rel in ("tmux/copy-mode.conf", "shell/copymode.zsh", "shell/copymode.bash", "shell/prompt-marks.zsh",
            "shell/prompt-marks.bash", "wezterm/iterm2_copy_mode.lua", "README.md"):
    expect(f"{rel} is installed", True, os.path.isfile(os.path.join(data, rel)))
begin, end = "# >>> linux-terminal-copy-mode >>>", "# <<< linux-terminal-copy-mode <<<"
expect(".zshrc is left alone", original[zshrc], read(zshrc))
for path in (zshenv, bashrc):
    text = read(path)
    expect(f"{os.path.basename(path)} starts with the marked block", True, text.startswith(begin + "\n"))
    expect(f"{os.path.basename(path)} keeps what was in it", True, text.endswith(end + "\n" + original[path]))
text = read(tmuxconf)
expect(".tmux.conf keeps what was in it, then sources the keys", True,
       text.startswith(original[tmuxconf] + begin + "\n") and "source-file -q" in text and text.endswith(end + "\n"))

installed = tree()
r = run("sh", os.path.join(repo, "install.sh"), "--binary", binary)
expect("installing again succeeds", 0, r.returncode)
expect("and changes nothing", installed, tree())

# --- use ---------------------------------------------------------------------

expect("a new zsh is wrapped and copies with Alt-Shift-C", (True, True, "copy-this-line"), use("zsh", ["zsh", "-i"]))
expect("a new bash too", (True, True, "copy-this-line"), use("bash", ["bash", "-i"]))
expect("a zsh login shell too", (True, True, "copy-this-line"), use("zsh", ["zsh", "-l", "-i"]))

expect("the wrapped zsh sees itself as before (SHLVL, environment, a pts, TERM)", plain_zsh, looks(["zsh", "-i"]))
expect("the wrapped bash too", plain_bash, looks(["bash", "-i"]))

# A shell that was given something to run is not a terminal session.
r = subprocess.run(["zsh", "-ic", "echo ran-$MY_ENV-${COPYMODE_TTY:-direct}"], capture_output=True, text=True, env=env, cwd=home, stdin=subprocess.DEVNULL)
expect("zsh -ic runs its command", "ran-1-direct", r.stdout.strip().splitlines()[-1] if r.stdout.strip() else r.stderr)
sh = Shell(["zsh", "-ic", "echo ran-on-a-terminal-${COPYMODE_TTY:-direct}"])
sh.until(b"ran-on-a-terminal", 5)
sh.read(0.3)
expect("zsh -ic on a terminal runs its command, unwrapped", True, b"ran-on-a-terminal-direct" in sh.log)
sh.close()
sh = Shell(["bash", "-ic", "echo ran-on-a-terminal-${COPYMODE_TTY:-direct}"])
sh.until(b"ran-on-a-terminal", 5)
sh.read(0.3)
expect("bash -ic too", True, b"ran-on-a-terminal-direct" in sh.log)
sh.close()
script = os.path.join(work, "script.zsh")
with open(script, "w") as f:
    f.write("echo script-${COPYMODE_TTY:-direct}\n")
sh = Shell(["zsh", "-i", script])
sh.until(b"script-", 5)
sh.read(0.3)
expect("and a script run with -i", True, b"script-direct" in sh.log)
sh.close()

# The relay starts once per terminal: a shell started from the wrapped
# shell is not wrapped again.
sh = Shell(["zsh", "-i"])
sh.until(b"READY> ")
sh.type(b"echo outer=$$ parent=$PPID\r", 0.4)
sh.type(b"zsh -i\r", 0.2)
sh.until(b"READY> ", 5)
sh.type(b"ps -o comm= -p $PPID\r", 0.5)
expect("a nested shell's parent is the first shell, not another relay", True, b"\r\nzsh\r\n" in sh.log)
sh.type(b"exit\r", 0.3)
sh.type(b"exit\r", 0.3)
sh.close()

# Switched off for new terminals.
os.makedirs(os.path.join(home, ".config/copymode"))
open(os.path.join(home, ".config/copymode/disabled"), "w").close()
expect("with ~/.config/copymode/disabled, new shells are left alone", (False, False, None), use("zsh", ["zsh", "-i"]))
os.remove(os.path.join(home, ".config/copymode/disabled"))
env["COPYMODE_DISABLE"] = "1"
expect("COPYMODE_DISABLE=1 too", (False, False, None), use("bash", ["bash", "-i"]))
del env["COPYMODE_DISABLE"]
env["TMUX"] = "/tmp/fake,1,0"
expect("inside tmux the relay is not started (tmux has its own copy mode)", (False, False, None), use("zsh", ["zsh", "-i"]))
del env["TMUX"]
env["SSH_CONNECTION"] = "10.0.0.1 1 10.0.0.2 22"
expect("nor in an SSH login", (False, False, None), use("zsh", ["zsh", "-i"]))
del env["SSH_CONNECTION"]

# A relay that does not run must not take the terminal with it.
real = os.path.join(home, ".local/bin/copymode")
os.rename(real, real + ".kept")
with open(real, "w") as f:
    f.write("#!/bin/sh\nexit 1\n")
os.chmod(real, 0o755)
expect("with a broken relay, zsh starts as if it were not there", (False, False, None), use("zsh", ["zsh", "-i"]))
os.remove(real)
os.rename(real + ".kept", real)

# The tmux half: a server with the installed configuration has the keys.
if subprocess.run(["sh", "-c", "command -v tmux"], capture_output=True).returncode == 0:
    sock = os.path.join(work, "t.sock")
    tmux = lambda *a: subprocess.run(["tmux", "-S", sock, *a], capture_output=True, text=True, env=env)
    tmux("-f", tmuxconf, "new-session", "-d", "-s", "t", "sleep 30")
    binding = tmux("list-keys", "-T", "root", "M-C").stdout
    # Alt-Shift-C opens copymode in a popup over the pane (tmux 3.3 and
    # later), with tmux's own copy mode where copymode is not found.
    expect("tmux loads the installed keys", (True, True), ("--tmux-open" in binding or "copy-mode" in binding.split()[-1:],
                                                       "copy-mode" in binding))
    expect("and keeps the user's own settings", "on", tmux("show", "-gv", "mouse").stdout.strip())
    tmux("kill-server")

# --- uninstall ---------------------------------------------------------------

r = run("sh", os.path.join(repo, "uninstall.sh"))
expect("uninstall.sh succeeds", (0, ""), (r.returncode, r.stderr))
for path, text in original.items():
    expect(f"{os.path.basename(path)} is as it was", text, read(path))
expect("the relay is gone", False, os.path.exists(real))
expect("the installed files are gone", False, os.path.exists(data))
expect("afterwards zsh is not wrapped", (False, False, None), use("zsh", ["zsh", "-i"]))
r = run("sh", os.path.join(repo, "uninstall.sh"))
expect("uninstalling again is harmless", 0, r.returncode)

# A home directory without any start-up file: the installer makes them and
# the uninstaller takes them away.
for path in original:
    os.remove(path)
r = run("sh", os.path.join(repo, "install.sh"), "--binary", binary, "--no-tmux")
expect("install into a bare home", 0, r.returncode)
expect("the zshenv is created", True, read(zshenv).startswith(begin))
expect("--no-tmux leaves tmux alone", False, os.path.exists(tmuxconf))
run("sh", os.path.join(repo, "uninstall.sh"))
expect("and removed again", (False, False), (os.path.exists(zshenv), os.path.exists(bashrc)))

# The tmux part alone.
r = run("sh", os.path.join(repo, "install.sh"), "--no-relay")
expect("--no-relay installs", 0, r.returncode)
expect("no relay", False, os.path.exists(real))
expect("no shell start-up lines", False, os.path.exists(zshenv))
expect("the tmux configuration", True, "copy-mode.conf" in read(tmuxconf))
run("sh", os.path.join(repo, "uninstall.sh"))
expect("all of it removed", {}, {k: v for k, v in tree().items() if "copymode" in k or "copy-mode" in k})

for failure in failures:
    print(failure, file=sys.stderr)
if failures:
    print(f"FAIL: {len(failures)} of {checks} checks", file=sys.stderr)
    sys.exit(1)
print(f"PASS: install, use, uninstall ({checks} checks)")
PY
