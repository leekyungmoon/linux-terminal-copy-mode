#!/usr/bin/env bash
# What the relay costs: output throughput, keystroke delay, shell start-up
# time and memory, each measured with and without it.
#
#   tests/bench.sh [MEGABYTES] [RUNS]
#
# The test is the terminal (the far end of a pseudo-terminal) and reads as
# fast as it can, so the output figures are the relay's own speed, not that
# of a terminal drawing text. Shell start-up runs zsh in an empty temporary
# home, four ways: alone, wrapped from ~/.zshenv (how install.sh sets it
# up), wrapped from ~/.zshrc instead, and started by the relay directly (a
# terminal profile's custom command).
#
# Nothing here passes or fails; it prints a table.

set -uo pipefail

unset TMUX TMUX_PANE TMUX_TMPDIR COPYMODE_TTY COPYMODE_DISABLE COPYMODE_BIN COPYMODE_FORCE
unset SSH_CONNECTION SSH_TTY XDG_DATA_HOME XDG_CONFIG_HOME ZDOTDIR

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
bin=${COPYMODE_BIN_BUILT:-${repo_root}/target/release/copymode}

if [[ ! -x ${bin} ]]; then
  printf 'SKIP: %s is not built (cargo build --release)\n' "${bin}" >&2
  exit 0
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/copymode-bench.XXXXXX") || exit 1
trap 'rm -rf -- "${work}"' EXIT

python3 -I - "${bin}" "${work}" "${repo_root}" "${1:-100}" "${2:-5}" <<'PY'
import fcntl, os, pty, select, statistics, struct, subprocess, sys, termios, time

binary, work, repo, megabytes, runs = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
home = os.path.join(work, "home")
os.makedirs(home)
env = {k: v for k, v in os.environ.items() if not k.startswith(("TMUX", "COPYMODE", "SSH_", "XDG_", "ZDOTDIR"))}
env.update(HOME=home, TERM="xterm-256color", COPYMODE_COPY_COMMAND="cat >/dev/null")


def spawn(argv, rows=50, cols=160, cwd=None):
    pid, fd = pty.fork()
    if pid == 0:
        if cwd:
            os.chdir(cwd)
        os.execvpe(argv[0], argv, env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    return pid, fd


def drain_to_exit(pid, fd):
    """Read everything until the child ends; bytes read."""
    total = 0
    answered = False
    while True:
        try:
            data = os.read(fd, 1 << 20)
        except OSError:
            break
        if not data:
            break
        if not answered and b"\x1b[6n" in data:
            os.write(fd, b"\x1b[1;1R")
            answered = True
        total += len(data)
    os.waitpid(pid, 0)
    os.close(fd)
    return total


def rss_kb(pid):
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return 0


def relay_processes(anchor):
    """The anchor and what it started (helper and relay), by pid."""
    out = subprocess.run(["ps", "-o", "pid=,ppid=,comm=", "-A"], capture_output=True, text=True).stdout
    return [int(l.split()[0]) for l in out.splitlines() if l.split()[2:3] == ["copymode"] and
            (int(l.split()[0]) == anchor or int(l.split()[1]) == anchor)]


print(f"copymode {subprocess.run([binary, '--version'], capture_output=True, text=True).stdout.split()[-1]}, "
      f"{os.cpu_count()} CPUs, {megabytes} MB of output, {runs} runs each\n")

# --- output --------------------------------------------------------------------

line_plain = "2026-12-03 12:00:00 INFO  worker[17]: processed batch 000123 in 4.56 ms (queue depth 12)\n"
line_colour = "\x1b[32m2026-12-03\x1b[0m \x1b[1;34mINFO\x1b[0m 처리 완료: 배치 000123, 4.56 ms \x1b[2m(대기 12)\x1b[0m\n"
workloads = {}
for name, line in (("plain text lines", line_plain), ("coloured lines with Korean", line_colour)):
    path = os.path.join(work, name.split()[0])
    data = line.encode()
    with open(path, "wb") as f:
        block = data * (1 << 20 // len(data) + 1)
        written = 0
        while written < megabytes << 20:
            f.write(block)
            written += len(block)
    workloads[name] = path

print(f"{'output':34}{'direct':>12}{'relay':>12}{'relay speed':>14}")
peak = {}
for name, path in workloads.items():
    size = os.path.getsize(path) / 1e6
    times = {"direct": [], "relay": []}
    for _ in range(runs):
        for kind, argv in (("direct", ["cat", path]), ("relay", [binary, "--", "cat", path])):
            start = time.perf_counter()
            pid, fd = spawn(argv)
            if kind == "relay":
                # Memory at the end of the run, read just before the output stops.
                total, answered, last_rss = 0, False, 0
                while True:
                    try:
                        data = os.read(fd, 1 << 20)
                    except OSError:
                        break
                    if not data:
                        break
                    if not answered and b"\x1b[6n" in data:
                        os.write(fd, b"\x1b[1;1R")
                        answered = True
                    total += len(data)
                    if total % (16 << 20) < len(data):
                        last_rss = max(last_rss, sum(rss_kb(p) for p in relay_processes(pid)))
                os.waitpid(pid, 0)
                os.close(fd)
                peak[name] = max(peak.get(name, 0), last_rss)
            else:
                drain_to_exit(pid, fd)
            times[kind].append(time.perf_counter() - start)
    d, r = statistics.median(times["direct"]), statistics.median(times["relay"])
    print(f"{name + f' ({size:.0f} MB)':34}{d:>10.2f} s{r:>10.2f} s{size / r:>9.0f} MB/s")
print()
for name, kb in peak.items():
    print(f"memory of the relay's processes while writing {name}: {kb / 1024:.1f} MB "
          f"(a scrollback of 100,000 lines)")

# --- keystrokes -----------------------------------------------------------------

print(f"\n{'keystroke echo':34}{'median':>12}{'95%':>12}{'99%':>12}")
for kind, argv in (("direct", ["cat"]), ("relay", [binary, "--", "cat"])):
    pid, fd = spawn(argv)
    time.sleep(0.4)
    while select.select([fd], [], [], 0.2)[0]:
        data = os.read(fd, 65536)
        if b"\x1b[6n" in data:
            os.write(fd, b"\x1b[1;1R")
    samples = []
    for i in range(3000):
        start = time.perf_counter()
        os.write(fd, b"x")
        got = b""
        while b"x" not in got:
            select.select([fd], [], [], 1.0)
            got += os.read(fd, 4096)
        samples.append((time.perf_counter() - start) * 1e6)
        if i % 10 == 0:
            time.sleep(0.0005)
    os.write(fd, b"\r\x04")
    try:
        drain_to_exit(pid, fd)
    except OSError:
        pass
    samples.sort()
    q = lambda p: samples[int(len(samples) * p)]
    print(f"{kind:34}{q(0.5):>9.0f} us{q(0.95):>9.0f} us{q(0.99):>9.0f} us")

# --- shell start-up ---------------------------------------------------------------

subprocess.run(["sh", os.path.join(repo, "install.sh"), "--binary", binary, "--no-tmux"], env=env, capture_output=True, check=True)
with open(os.path.join(home, ".zshrc"), "a") as f:
    f.write("PS1='READY> '\n")
# The same start-up line in ~/.zshrc instead, for comparison.
late = os.path.join(work, "late")
os.makedirs(late)
with open(os.path.join(home, ".zshenv")) as f:
    block = f.read()
with open(os.path.join(late, ".zshrc"), "w") as f:
    f.write(block + "PS1='READY> '\n")


def start_up(argv, extra=None):
    global env
    saved = dict(env)
    env.update(extra or {})
    start = time.perf_counter()
    pid, fd = spawn(argv, cwd=home)
    seen = b""
    while b"READY> " not in seen:
        if not select.select([fd], [], [], 10)[0]:
            break
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if b"\x1b[6n" in data:
            os.write(fd, b"\x1b[1;1R")
        seen += data
    took = (time.perf_counter() - start) * 1000
    wrapped = b"\x1b[6n" in seen
    rss = sum(rss_kb(p) for p in relay_processes(pid)) if wrapped else 0
    os.write(fd, b"exit\r")
    try:
        drain_to_exit(pid, fd)
    except OSError:
        pass
    env = saved
    return took, wrapped, rss


zsh = subprocess.run(["sh", "-c", "command -v zsh"], capture_output=True, text=True).stdout.strip()
if zsh:
    cases = (
        ("zsh alone", [zsh, "-i"], {"COPYMODE_DISABLE": "1"}),
        ("wrapped from ~/.zshenv (install.sh)", [zsh, "-i"], None),
        ("wrapped from ~/.zshrc", [zsh, "-i"], {"ZDOTDIR": late}),
        ("started by the relay (profile command)", [binary, "--", zsh, "-i"], None),
    )
    # Taking turns, so that whatever else the machine is doing falls on all
    # of them alike. zsh's own start-up time comes in two clusters some
    # 15 ms apart; the fastest and the lower quartile show what the relay
    # adds, the median what a mixed run looks like.
    results = {label: [] for label, _, _ in cases}
    for _ in range(max(runs * 8, 40)):
        for label, argv, extra in cases:
            results[label].append(start_up(argv, extra))
    print(f"\n{'zsh start-up to the first prompt':42}{'fastest':>10}{'25%':>10}{'median':>10}{'relay':>8}")
    idle = 0
    for label, _, _ in cases:
        took = sorted(r[0] for r in results[label])
        idle = max(idle, max(r[2] for r in results[label]))
        print(f"{label:42}{took[0]:>7.1f} ms{took[len(took) // 4]:>7.1f} ms{statistics.median(took):>7.1f} ms"
              f"{'yes' if results[label][0][1] else 'no':>8}")
    print(f"\nmemory of the relay's processes at a fresh prompt: {idle / 1024:.1f} MB")
PY
