#!/usr/bin/env bash
# Compare copymode's screen model with VTE, the engine of GNOME Terminal.
#
# The same bytes are fed to an off-screen VteTerminal (never shown) and to
# `copymode __model`; the visible rows, the scrollback, the cursor and the
# line wrapping must agree. Fixed cases come first, then random streams.
#
#   tests/test-model-vte.sh [RANDOM_CASES] [SEED]
#
# The default (300 random streams from seed 1) agrees in every check, and so
# do seeds 7, 23 and 42. The model is not VTE, though: another seed can find
# the odd stream where they part, so far only after several resizes in a
# row with a coloured background being scrolled in between (seed 11: one
# stream, 4 of 1393 checks). SHRINK=n reduces the first n failing random
# cases to a minimal input and SHOW=n prints n failures in full.
#
# Skips when the VTE introspection data or a display is missing.

set -uo pipefail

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

python3 -I - "${bin}" "${1:-300}" "${2:-1}" "${SHRINK:-0}" <<'PY'
import json, os, random, re, subprocess, sys, unicodedata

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

binary, random_cases, seed, max_shrink = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
HISTORY = 2000


def pump(ms):
    loop = GLib.MainLoop()
    GLib.timeout_add(ms, loop.quit)
    loop.run()


def vte_text(term, r0, r1, cols):
    res = term.get_text_range_format(Vte.Format.TEXT, r0, 0, r1, cols)
    return res[0] if isinstance(res, tuple) else res


def display_width(ch):
    if unicodedata.combining(ch) or unicodedata.category(ch) in ("Mn", "Me", "Cf"):
        return 0
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1


def expand_tabs(text, cols):
    """VTE keeps a tab as one character; the model stores the blanks."""
    out, col = [], 0
    for ch in text:
        if ch == "\t":
            stop = min((col // 8 + 1) * 8, cols - 1)
            out.append(" " * max(stop - col, 1))
            col = max(stop, col + 1)
        else:
            out.append(ch)
            col += display_width(ch)
    return "".join(out)


def run_vte(rows, cols, steps):
    term = Vte.Terminal()
    win = Gtk.OffscreenWindow()
    win.add(term)
    term.set_size(cols, rows)
    term.set_scrollback_lines(HISTORY)
    replies = []
    term.connect("commit", lambda _t, text, _size: replies.append(text))
    for step in steps:
        if step[0] == "feed":
            term.feed(step[1])
        else:
            pump(110)  # let VTE take in what was fed before the size changes
            term.set_size(step[2], step[1])
    # An unmapped VteTerminal processes its input on a timer. Ask where the
    # cursor is: the answer is relative to the screen, which locates the
    # screen among VTE's absolute row numbers.
    pump(110)
    term.feed(b"\x1b[6n")
    report = None
    for _ in range(40):
        pump(30)
        report = re.search(r"\x1b\[(\d+);(\d+)R", "".join(replies))
        if report:
            break
    if not report:
        raise RuntimeError("VTE did not report its cursor")
    crow, ccol = int(report.group(1)) - 1, int(report.group(2)) - 1
    cols_now, rows_now = term.get_column_count(), term.get_row_count()
    # Leaving origin mode homes the cursor to the top of the screen, whatever
    # the margins are: that row is where the screen starts.
    # A second report tells when VTE has taken that in.
    replies.clear()
    term.feed(b"\x1b[?6l\x1b[6n")
    for _ in range(40):
        pump(30)
        if "\x1b[1;1R" in "".join(replies):
            break
    else:
        raise RuntimeError("VTE did not home its cursor")
    _cx, top = term.get_cursor_position()
    adj = term.get_vadjustment()
    kept = int(adj.get_value() - adj.get_lower())
    lines = [vte_text(term, r, r, cols_now).rstrip("\n") for r in range(top - kept, top + rows_now)]
    logical = vte_text(term, top - kept, top + rows_now - 1, cols_now)
    state = dict(history=[expand_tabs(l, cols_now).rstrip() for l in lines[:kept]],
                 rows=[expand_tabs(l, cols_now).rstrip() for l in lines[kept:]],
                 cursor=[crow, ccol],
                 logical=None if "\t" in logical else logical.rstrip("\n").split("\n"))
    win.destroy()
    return state


def run_model(rows, cols, steps):
    script = []
    for step in steps:
        if step[0] == "feed":
            script.append("feed " + step[1].hex())
        else:
            script.append(f"resize {step[1]} {step[2]}")
    script += ["normalize", "dump"]
    out = subprocess.run([binary, "__model", str(rows), str(cols), str(HISTORY)],
                         input="\n".join(script) + "\n", capture_output=True, text=True, check=True).stdout
    d = json.loads(out.strip().splitlines()[-1])
    logical, line = [], ""
    if d["alt"]:
        d["history"], d["history_wrapped"] = [], []
    for text, wrapped in zip(d["history"] + d["rows"], d["history_wrapped"] + d["wrapped"]):
        line += text
        if not wrapped:
            logical.append(line.rstrip())
            line = ""
    if line:
        logical.append(line.rstrip())
    # What the terminal would report: relative to the margins in origin
    # mode. The alternate screen has no scrollback.
    cursor = [d["cursor"][0] - (d["region"][0] if d["origin"] else 0), d["cursor"][1]]
    history = [] if d["alt"] else [l.rstrip() for l in d["history"]]
    return dict(history=history, rows=[l.rstrip() for l in d["rows"]], cursor=cursor, logical=logical)


def normalise(state):
    if state["logical"] is None:
        return state
    logical = [l.rstrip() for l in state["logical"]]
    while logical and logical[-1] == "":
        logical.pop()
    return dict(state, logical=logical)


E = "\x1b"
FIXED = [
    ("plain text", 4, 20, [b"hello\r\nworld"]),
    ("wrap at the margin", 4, 10, [b"0123456789abcdefghijKLM\r\nnext"]),
    ("exactly one row then newline", 4, 10, [b"0123456789\r\nabc"]),
    ("scroll into history", 3, 10, [b"1\r\n2\r\n3\r\n4\r\n5\r\n6"]),
    ("korean", 4, 11, ["한글 입력 테스트입니다 abc 가나다라마바사".encode()]),
    ("wide char at the margin", 4, 5, ["ab한글cd".encode()]),
    ("combining", 3, 10, ["éä 한́".encode()]),
    ("emoji", 3, 10, ["a😀b👍🏽c".encode()]),
    ("backspace and overwrite", 3, 10, [b"abcdef\b\b\bXY\rZ"]),
    ("tabs", 3, 30, [b"a\tb\tc\td\r\n12345678\tx\ty"]),
    ("cursor addressing", 5, 10, [f"{E}[3;4Hx{E}[1;1Hy{E}[5;10Hz{E}[2Aw{E}[3Dv{E}[1Bu{E}[2Ct".encode()]),
    ("erase in line", 3, 10, [f"0123456789{E}[1;5H{E}[K\r\n0123456789{E}[2;5H{E}[1K\r\n0123456789{E}[2K".encode()]),
    ("erase in display", 4, 6, [f"aaaaaa\r\nbbbbbb\r\ncccccc\r\ndddddd{E}[2;3H{E}[J{E}[1;4H{E}[1J".encode()]),
    ("clear screen keeps history", 4, 10, [f"one\r\ntwo\r\nthree{E}[H{E}[2Jfresh".encode()]),
    ("clear screen and history", 3, 10, [f"1\r\n2\r\n3\r\n4\r\n5{E}[H{E}[2J{E}[3Jx".encode()]),
    ("insert and delete chars", 3, 10, [f"0123456789{E}[1;3H{E}[2@{E}[1;8H{E}[2P{E}[1;1H{E}[3X".encode()]),
    ("insert and delete lines", 5, 5, [f"a\r\nb\r\nc\r\nd\r\ne{E}[2;3H{E}[2L{E}[4;1H{E}[M".encode()]),
    ("scroll region", 6, 5, [f"a\r\nb\r\nc\r\nd\r\ne\r\nf{E}[2;4r{E}[4;1H\r\n\r\nX{E}[2;1H{E}MY{E}[r{E}[6;1H\r\nZ".encode()]),
    ("scroll up and down", 4, 5, [f"a\r\nb\r\nc\r\nd{E}[2S{E}[1T".encode()]),
    ("reverse index at top", 3, 5, [f"a\r\nb\r\nc{E}[1;1H{E}M{E}Mx".encode()]),
    ("index and next line", 3, 5, [f"ab{E}Dcd{E}Eef".encode()]),
    ("origin mode", 6, 6, [f"{E}[2;4r{E}[?6h{E}[1;1Hx{E}[9;9Hy{E}[?6l{E}[1;1Hz".encode()]),
    ("save and restore", 3, 10, [f"abc{E}7{E}[3;5Hxy{E}8Z{E}[s{E}[1;1HQ{E}[uW".encode()]),
    ("alternate screen", 3, 10, [f"main{E}[?1049halt\r\n1\r\n2\r\n3{E}[?1049l+".encode()]),
    ("alternate screen 47", 3, 10, [f"main{E}[?47hALT{E}[?47l+".encode()]),
    ("alternate screen from the last column", 3, 5, [f"abcde{E}[?1049hX{E}[?1049lY".encode()]),
    ("alternate screen 47 from the last column", 3, 5, [f"abcde{E}[?47hX{E}[?47lY".encode()]),
    ("alternate screen 1047 from the last column", 3, 5, [f"abcde{E}[?1047hXabcd{E}[?1047lY".encode()]),
    ("autowrap off", 2, 5, [f"{E}[?7labcdefgh{E}[?7h".encode()]),
    ("insert mode", 2, 10, [f"abcdef{E}[1;3H{E}[4hXY{E}[4lZ".encode()]),
    ("repeat", 2, 12, [f"ab{E}[3b-{E}[2b".encode()]),
    ("line drawing", 2, 10, [f"{E}(0lqqk{E}(Bx\x0e{E})0q\x0fq".encode()]),
    ("pending wrap then CR", 3, 5, [b"abcde\rX\r\nabcde\nY"]),
    ("pending wrap then cursor moves", 3, 5, [f"abcde{E}[Dx{E}[2;1Habcde{E}[Cy".encode()]),
    ("pending wrap then erase", 3, 5, [f"abcde{E}[K!{E}[2;1Habcde{E}[1K!".encode()]),
    ("backspace after pending wrap", 2, 5, [b"abcde\bX"]),
    ("tab at the margin", 2, 10, [b"abcdefgh\t\tX"]),
    ("decaln", 3, 4, [f"{E}#8{E}[2;2Hx".encode()]),
    ("soft reset", 3, 10, [f"{E}[2;3r{E}[?6h{E}[4h{E}[!pabc{E}[1;1HX".encode()]),
    ("full reset", 3, 10, [f"a\r\nb\r\nc\r\nd{E}cnew".encode()]),
    ("wide overwrite", 2, 10, ["한글한글".encode() + f"{E}[1;2Hx{E}[1;6Hyy".encode()]),
    ("wide insert and delete", 2, 10, ["한글ab".encode() + f"{E}[1;2H{E}[P{E}[1;4H{E}[@".encode()]),
    ("erase with colour", 3, 10, [f"abc{E}[41m{E}[K{E}[m\r\ndef".encode()]),
    ("narrower", 4, 10, [b"0123456789abcde\r\nxy", ("resize", 4, 5)]),
    ("narrower then wider", 4, 10, [b"0123456789abcde\r\nxy", ("resize", 4, 5), ("resize", 4, 20)]),
    ("wider pulls history down", 3, 10, [b"0123456789abcde\r\n1\r\n2\r\n3\r\n4", ("resize", 3, 20)]),
    ("narrower with history", 3, 10, [b"0123456789abcde\r\n1\r\n2\r\n3\r\n4", ("resize", 3, 4)]),
    ("shorter", 5, 10, [b"a\r\nb\r\nc\r\nd\r\ne", ("resize", 3, 10)]),
    ("shorter with empty rows below", 5, 10, [b"a\r\nb", ("resize", 3, 10)]),
    ("taller", 3, 10, [b"a\r\nb\r\nc\r\nd\r\ne", ("resize", 5, 10)]),
    ("taller without history", 3, 10, [b"a\r\nb", ("resize", 5, 10)]),
    ("korean rewrap", 4, 10, ["한글한글한글한글 끝".encode(), ("resize", 4, 7), ("resize", 4, 13)]),
    ("resize then more output", 3, 10, [b"0123456789abc", ("resize", 3, 6), b"DEF\r\nnext"]),
    ("both at once", 4, 10, [b"0123456789abcde\r\n1\r\n2\r\n3\r\n4", ("resize", 6, 7)]),
]

WORDS = ["hello", "world", "ls -la", "x", "한글", "테스트", "가", "😀", "é", "é", "0123456789", "a b c", "~/dev", "$ "]


def random_case(rng, size):
    """A list of small operations: bytes to feed or a resize.

    Two kinds of stream. One draws on every operation the model knows and
    keeps its size. The other is what a shell and line-oriented programs
    write (text, newlines, colours, erasing, cursor steps within the text)
    and is resized along the way. Resizes are compared on the second kind
    only: for a cursor addressed into rows that were never written, for
    lines scrolled down within a region and for tabs, VTE rewraps by rules
    of its own ring that the model does not copy.
    """
    rows, cols = rng.randint(2, 8), rng.randint(3, 24)
    ops = []

    def n(limit=4):
        return rng.choice(["", str(rng.randint(1, limit))])

    if rng.random() < 0.4:
        for _ in range(rng.randint(2, size)):
            k = rng.random()
            if k < 0.50:
                op = rng.choice(WORDS) * rng.randint(1, 3)
            elif k < 0.66:
                # A terminal in its usual mode never sees a bare line feed:
                # the kernel sends CR LF.
                op = rng.choice(["\r\n", "\r\n", "\r", "\b"])
            elif k < 0.72:
                op = f"{E}[{n()}{rng.choice('ACD')}"
            elif k < 0.78:
                op = f"{E}[{rng.choice(['', '0', '1', '2'])}K"
            elif k < 0.81:
                op = rng.choice([f"{E}[J", f"{E}[H{E}[2J", f"{E}[H{E}[2J{E}[3J"])
            elif k < 0.86:
                op = f"{E}[{rng.choice(['1', '31', '42', '0', '7', '38;5;99', '48;2;1;2;3', '4:3'])}m"
            else:
                op = ("resize", rng.randint(2, 8), rng.randint(3, 24))
            ops.append(op)
        return rows, cols, ops

    for _ in range(rng.randint(2, size)):
        k = rng.random()
        if k < 0.42:
            op = rng.choice(WORDS) * rng.randint(1, 3)
        elif k < 0.52:
            op = rng.choice(["\r\n", "\n", "\r", "\b", "\t"])
        elif k < 0.60:
            op = f"{E}[{rng.randint(1, rows + 1)};{rng.randint(1, cols + 1)}H"
        elif k < 0.68:
            op = f"{E}[{n()}{rng.choice('ABCDEFG')}"
        elif k < 0.74:
            op = f"{E}[{rng.choice(['', '0', '1', '2'])}{rng.choice('JK')}"
        elif k < 0.80:
            op = f"{E}[{n()}{rng.choice('LMP@XST')}"
        elif k < 0.84:
            top = rng.randint(1, rows)
            op = f"{E}[{top};{rng.randint(top, rows)}r"
        elif k < 0.88:
            op = rng.choice([f"{E}M", f"{E}D", f"{E}E", f"{E}7", f"{E}8", f"{E}[{n(6)}b"])
        elif k < 0.92:
            op = rng.choice([f"{E}[?1049h", f"{E}[?1049l", f"{E}[?6h", f"{E}[?6l", f"{E}[?7l", f"{E}[?7h",
                             f"{E}[4h", f"{E}[4l", f"{E}[r"])
        elif k < 0.97:
            op = f"{E}[{rng.choice(['1', '31', '42', '0', '7', '38;5;99', '48;2;1;2;3', '4:3'])}m"
        else:
            op = rng.choice([f"{E}[H{E}[2J", f"{E}[3J", f"{E}[!p"])
        ops.append(op)
    return rows, cols, ops


def to_items(ops):
    """Join neighbouring byte operations into single feeds."""
    items, chunk = [], []
    for op in ops:
        if isinstance(op, tuple):
            if chunk:
                items.append("".join(chunk).encode())
                chunk = []
            items.append(op)
        else:
            chunk.append(op)
    if chunk:
        items.append("".join(chunk).encode())
    return items


def as_steps(items):
    return [("feed", s) if isinstance(s, bytes) else s for s in items]


def describe(steps):
    return " | ".join(repr(s[1]) if s[0] == "feed" else f"resize {s[1]}x{s[2]}" for s in steps)


failures, checks = [], 0
ALL = ("rows", "history", "cursor", "logical")


def differences(rows, cols, items):
    steps = as_steps(items)
    want = normalise(run_vte(rows, cols, steps))
    got = normalise(run_model(rows, cols, steps))
    return [(f, want[f], got[f]) for f in ALL if want[f] is not None and want[f] != got[f]], \
        sum(1 for f in ALL if want[f] is not None)


def check(name, rows, cols, items):
    global checks
    diffs, compared = differences(rows, cols, items)
    checks += compared
    for field, want, got in diffs:
        failures.append(f"FAIL: {name} [{rows}x{cols}] {field}\n  vte:   {want!r}\n  model: {got!r}\n"
                        f"  input: {describe(as_steps(items))}")
    return not diffs


def shrink(rows, cols, ops):
    """Drop operations while the case still fails."""
    changed = True
    while changed and len(ops) > 1:
        changed = False
        for i in range(len(ops)):
            trial = ops[:i] + ops[i + 1:]
            if trial and differences(rows, cols, to_items(trial))[0]:
                ops, changed = trial, True
                break
    return ops


for name, rows, cols, items in FIXED:
    check(name, rows, cols, items)

rng = random.Random(seed)
shrunk = 0
for i in range(random_cases):
    rows, cols, ops = random_case(rng, 6 if i < random_cases // 2 else 40)
    if not check(f"random #{i} (seed {seed})", rows, cols, to_items(ops)) and shrunk < max_shrink:
        shrunk += 1
        small = shrink(rows, cols, ops)
        diffs, _ = differences(rows, cols, to_items(small))
        print(f"MINIMAL for random #{i} [{rows}x{cols}]: {describe(as_steps(to_items(small)))}", file=sys.stderr)
        for field, want, got in diffs:
            print(f"   {field}: vte {want!r} model {got!r}", file=sys.stderr)

for failure in failures[:int(os.environ.get('SHOW', '6'))]:
    print(failure, file=sys.stderr)
if failures:
    print(f"FAIL: {len(failures)} of {checks} checks", file=sys.stderr)
    sys.exit(1)
print(f"PASS: model matches VTE ({checks} checks: {len(FIXED)} fixed cases, {random_cases} random)")
PY
