# linux-terminal-copy-mode

Mac iTerm2의 Copy Mode(⇧⌘C)를 Linux 터미널에서 같은 키로 씁니다. 마우스 없이 셸 출력을 키보드로 골라 시스템 클립보드에 복사합니다. 터미널 프로그램을 바꾸지 않아도 되고, tmux가 없어도 됩니다.

Mac의 ⌘ 자리(스페이스 바 바로 옆)는 PC 키보드에서 Alt입니다. 그래서 ⇧⌘C는 **Alt+Shift+C**, ⌘C는 **Alt+C**가 됩니다. PC에서 익숙한 **Ctrl+C**로도 복사됩니다.

## 키

키는 [iTerm2 Copy Mode 문서](https://iterm2.com/documentation-copymode.html)를 따릅니다. 일반 터미널(중계기)과 tmux 안에서 같습니다.

| iTerm2 | Linux | 동작 |
|---|---|---|
| ⇧⌘C | Alt+Shift+C | copy mode 들어가기, 다시 누르면 나가기 |
| Space, v | 같음 | 글자 단위 선택 시작, 다시 누르면 선택 해제 |
| V / Ctrl+V | 같음 | 줄 / 사각 선택 |
| Ctrl+Space | 같음 | 선택 멈춤 |
| ⌘C, y, Ctrl+K | Alt+C, Ctrl+C, y, Ctrl+K | 복사하고 나가기 (선택이 없으면 클립보드는 그대로 두고 나가기) |
| Esc, q, Ctrl+G | 같음 | 나가기 |
| h j k l, 방향키 | 같음 | 한 칸 이동. 위아래로 옮길 때는 iTerm2처럼 열이 그대로입니다(짧은 줄에서도 글자 끝으로 당겨지지 않음) |
| w b, Tab, ⇧Tab, ⌥←/→, ⌥B/F | 같음 (⌥ = Alt) | 단어 이동 |
| 0 ^ $, ⌥M | 같음 | 줄 처음, 들여쓰기 시작, 줄 끝 |
| Return | 같음 | 다음 줄 처음 |
| H M L, Ctrl+B/F, PgUp/PgDn, g G | 같음 | 화면·문서 이동 |
| [ ] | 같음 | 이전·다음 프롬프트 |
| o | 같음 | 선택의 반대쪽 끝으로 |

tmux의 vi 키도 그대로 됩니다: `e` `W` `B` `E`(단어), Ctrl+U/D(반 화면), Ctrl+E/Y(한 줄 스크롤), `/` `?` `n` `N`(검색), `f` `F` `t` `T` `;` `,`(줄 안에서 글자 찾기), `{` `}`(빈 줄), 숫자(반복: `5j`).

### 커서

iTerm2의 copy mode 커서는 두 칸 너비의 흰 역삼각형과 글자 왼쪽 세로 막대입니다. 터미널은 커서를 블록·밑줄·막대로만 그리므로, 여기서는 그 삼각형을 커서 **윗줄**에 삼각형 문자(◥◤, 터미널이 칸에 꽉 차게 그림)로 그려 커서 글자의 왼쪽 가장자리를 가리키게 하고, 그 가장자리에 터미널의 세로 막대 커서를 두고, 커서 글자는 반전해 눈에 띄게 합니다. 커서 글자는 가리지 않고, 커서가 있는 동안 윗줄 두 칸만 가립니다(움직이면 다시 보임). 화면 맨 윗줄에서는 삼각형 없이 반전만 합니다. 선택하는 동안에는 iTerm2처럼 하늘색(`#c1deff`)으로 바뀝니다. `cursor-style`로 다른 모양을 고를 수 있습니다.

## 어디서 동작하나

- **일반 터미널 (GNOME Terminal 등)**: `copymode`라는 중계기가 셸과 터미널 사이에서 동작합니다. tmux가 없어도 됩니다.
- **tmux 안**: Alt+Shift+C가 같은 copy mode를 pane 위에 테두리 없는 팝업으로 정확히 겹쳐 띄웁니다(tmux 3.3 이상, `copymode` 설치 시). 커서와 키가 tmux 밖과 같습니다. 그 밖의 경우와 마우스 휠로 들어가는 copy mode는 tmux 자체 copy mode를 같은 키로 맞춘 것입니다(`tmux/copy-mode.conf`).
- **WezTerm**: WezTerm 자체 copy mode를 같은 키로 맞추는 모듈이 들어 있습니다(`wezterm/`, 선택 사항).
- **macOS**: iTerm2에 이미 있는 기능이라, tmux 설정만 설치합니다.

## 설치

Rust(cargo)가 필요합니다. 없으면 [rustup.rs](https://rustup.rs)로 설치합니다(홈 디렉터리 아래에 깔리고 sudo가 필요 없습니다).

```sh
git clone https://github.com/leekyungmoon/linux-terminal-copy-mode
cd linux-terminal-copy-mode
./install.sh
```

설치 스크립트가 하는 일은 네 가지이고, 모두 sudo 없이 홈 디렉터리 안에서 끝납니다. 여러 번 실행해도 결과가 같습니다.

1. 중계기를 빌드해 `~/.local/bin/copymode`에 둡니다.
2. tmux 설정과 셸 스크립트를 `~/.local/share/linux-terminal-copy-mode`에 복사합니다.
3. `~/.zshenv`와 `~/.bashrc` 맨 위에 표시가 달린 블록을 넣습니다. 새로 여는 대화형 셸이 중계기 안에서 시작됩니다.
4. tmux 설정 파일 끝에 표시가 달린 블록을 넣어 `tmux/copy-mode.conf`를 불러옵니다.

새로 여는 터미널부터 적용됩니다. 이미 열려 있는 터미널과 tmux 세션은 건드리지 않습니다.

| 하고 싶은 것 | 방법 |
|---|---|
| 새 터미널에서 끄기 | `touch ~/.config/copymode/disabled` (다시 켜려면 파일 삭제) |
| 셸 하나만 끄고 실행 | `COPYMODE_DISABLE=1 zsh` |
| 제거 | `./uninstall.sh` (넣었던 블록과 파일을 모두 지웁니다. 설정 파일은 남깁니다) |
| tmux 설정만 설치 | `./install.sh --no-relay` |
| 셸·tmux 설정 파일은 직접 관리 | `./install.sh --no-shell --no-tmux` |

## 동작 방식

```
터미널 ⇄ copymode (중계기) ⇄ 셸과 그 안의 프로그램
```

- **평소에는 통과만 시킵니다.** 프로그램이 쓴 바이트를 한 글자도 바꾸지 않고 터미널로 보냅니다. 그래서 화면 모양, 터미널 자체의 스크롤, 마우스 선택, Ctrl+Shift+C/V, 한글 입력이 그대로입니다. 시작할 때 한 번, 터미널에 커서 위치를 묻는 것(`ESC [ 6 n`)만 예외입니다.
- **화면을 따라 그립니다.** 통과시키는 출력을 읽어 화면 모델을 따로 유지합니다. 넓은 문자(한글), 접힌 긴 줄, 대체 화면, 프롬프트 표식, 스크롤백 10만 줄을 기억합니다.
- **Alt+Shift+C를 누르면** 터미널의 대체 화면에 그 모델을 그리고, 거기서 커서와 선택을 움직입니다. 나가면 터미널이 원래 화면을 스스로 되돌리므로, 화면·커서·스크롤백이 누르기 전과 똑같습니다. copy mode 동안 프로그램이 쓴 출력은 모아 두었다가 나갈 때 이어서 보냅니다.
- **less나 vim 같은 전체 화면 프로그램 위에서는** 그 화면에 덮어 그리고, 나갈 때 모델로 화면을 다시 그립니다.
- **tmux가 실행 중이면** 키를 그대로 넘깁니다. tmux 설정이 그 pane 위에 같은 copy mode를 팝업으로 띄웁니다. 팝업은 `tmux capture-pane`으로 pane 내용·색·기록을 받아 같은 화면 모델에 넣습니다. 보이는 화면을 먼저 띄우고(약 20~40ms), 기록은 이어서 붙입니다(10만 줄이면 약 0.2초).
- **터미널은 여전히 실행 중인 프로그램을 압니다.** GNOME Terminal은 탭을 닫을 때 프로그램이 실행 중이면 경고합니다. 중계기 뒤에서도 이 경고가 그대로 뜹니다.
- **실패해도 셸은 뜹니다.** 중계기가 시작하지 못하면 셸을 그대로 실행합니다. 화면 모델에 오류가 나면 그 터미널에서는 copy mode만 꺼지고 통과는 계속됩니다.

## 설정

`~/.config/copymode/config`에 `이름 = 값` 형식으로 씁니다. 같은 이름의 환경 변수(`COPYMODE_COPY_COMMAND` 등)가 있으면 그것이 우선합니다. 새로 여는 터미널부터 적용됩니다.

| 이름 | 기본값 | 뜻 |
|---|---|---|
| `copy-command` | 자동 | 복사한 텍스트를 표준 입력으로 받는 명령. 비워 두면 `wl-copy`, `xclip`, `xsel`, `pbcopy` 중 먼저 찾은 것을 쓰고, 없으면 터미널에 OSC 52로 보냅니다 |
| `cursor-style` | `iterm2` | copy mode 커서 모양. `iterm2`는 위의 모양, `tee`는 윗줄 대신 커서 글자와 앞 글자 위에 가로줄(overline), 그 밖에 터미널 커서만 쓰는 `block`, `underline`, `bar` (앞에 `blinking-`) |
| `cursor-colour` | `default` | copy mode 커서 색. `default`는 터미널 자체 커서 색 |
| `cursor-colour-selecting` | `#c1deff` | 선택하는 동안의 커서 색 (iTerm2와 같은 하늘색) |
| `selection-bg`, `selection-fg` | `yellow`, `black` | 선택 영역 색 (tmux 기본값과 같음). `#rrggbb`도 됩니다 |
| `history-limit` | `100000` | 기억하는 스크롤백 줄 수 |
| `passthrough` | `tmux` | 이 프로그램이 실행 중이면 키를 넘깁니다. 쉼표로 여러 개 |

## tmux

tmux 3.2 이상에서 동작합니다(팝업, `[ ]`, 커서 변경은 3.3 이상). `install.sh`가 설정 파일에 넣는 것은 이 한 줄입니다.

```tmux
source-file -q "$HOME/.local/share/linux-terminal-copy-mode/tmux/copy-mode.conf"
```

이미 실행 중인 tmux에는 `tmux source-file ~/.local/share/linux-terminal-copy-mode/tmux/copy-mode.conf`로 적용합니다.

- Alt+Shift+C는 `copymode --tmux-open`을 실행해 pane과 같은 위치·크기의 테두리 없는 팝업(`display-popup -B`)에 copy mode를 띄웁니다. `copymode`는 PATH, 그다음 `~/.local/bin`에서 찾고, 없거나 tmux가 3.3보다 오래되었으면 tmux 자체 copy mode가 열립니다.
- 팝업의 복사는 `~/.config/copymode/config`의 `copy-command`, 없으면 tmux의 `copy-command`로 가고, tmux 붙여넣기 버퍼에도 들어갑니다(tmux 자체 복사와 같음).
- 기본 커서(`iterm2`)는 보통 문자와 반전만 써서 tmux를 그대로 통과합니다. `tee` 모양의 가로줄(overline)은 tmux가 터미널이 지원한다고 알아야 보여서, 설정이 `terminal-features`에 `xterm*:overline`을 넣습니다(설정을 읽은 뒤 붙은 클라이언트부터).
- tmux 자체 copy mode(마우스 휠로 들어갈 때 등)는 커서가 블록이고, `@copy_mode_cursor_style`, `@copy_mode_cursor_colour`로 바꿉니다. 복사는 tmux의 `copy-command`로 가고, 이미 지정해 둔 `copy-command`가 있으면 그대로 둡니다.

## 프롬프트 표식 (`[ ]` 이동용)

셸이 OSC 133으로 프롬프트 위치를 알려야 `[ ]`가 동작합니다.

- powerlevel10k: `~/.p10k.zsh`에 `typeset -g POWERLEVEL9K_TERM_SHELL_INTEGRATION=true`
- 그 밖의 zsh: `~/.zshrc`에서 `source ~/.local/share/linux-terminal-copy-mode/shell/prompt-marks.zsh`
- bash: `~/.bashrc` 끝에서 `source ~/.local/share/linux-terminal-copy-mode/shell/prompt-marks.bash`

## WezTerm (선택)

`wezterm/iterm2_copy_mode.lua`를 `wezterm.lua` 옆에 두고 설정 마지막에서 불러옵니다. 예시는 `wezterm/example.lua`에 있습니다. WezTerm은 copy mode 커서 모양을 블록으로 고정하므로, 색(주황)으로만 구분합니다.

```lua
require('iterm2_copy_mode').apply(config)
```

## 테스트

```sh
cargo test                            # 화면 모델, 키 해석, copy mode 동작
bash tests/test-relay.sh              # 중계기: 가짜 터미널과 임시 tmux로 실제 키 입력과 화면 검증
bash tests/test-relay-vte.sh          # 중계기를 GNOME Terminal의 엔진(VTE) 위에서 검증
bash tests/test-model-vte.sh          # 화면 모델을 VTE와 같은 입력으로 비교 (고정 54건 + 무작위 300건)
bash tests/test-install.sh            # 빈 홈 디렉터리에서 설치 → 사용 → 재설치 → 제거
bash tests/test-tmux-popup.sh         # tmux 안: 임시 tmux 서버에서 팝업 위치·화면·키·복사 검증
bash tests/test-tmux-copy-mode.sh     # tmux 자체 copy mode: 임시 tmux 서버에서 실제 키 입력 검증
bash tests/test-wezterm-copy-mode.sh  # WezTerm 모듈: wezterm show-keys로 키 설정 검증
bash tests/bench.sh                   # 성능 측정 (통과/실패 없음)
```

모든 테스트는 임시 디렉터리와 따로 띄운 tmux 서버에서 돌고, 복사는 파일에 쓰는 가짜 명령으로 받습니다. 쓰고 있는 세션, 클립보드, 홈 디렉터리를 건드리지 않습니다. VTE 테스트는 화면에 창을 띄우지 않으며, VTE 연동 패키지(`gir1.2-vte-2.91`)가 없으면 건너뜁니다.

## 성능

`tests/bench.sh`로 잰 값입니다(8코어 노트북, Ubuntu 24.04). 테스트 프로그램이 터미널 역할을 하며 최대한 빨리 읽으므로, 출력 수치는 중계기 자체의 속도입니다.

| 항목 | 중계기 없음 | 중계기 있음 |
|---|---|---|
| 105MB 출력 (일반 텍스트 줄) | 0.55초 | 0.86초 (123MB/s) |
| 105MB 출력 (색과 한글이 섞인 줄) | 0.56초 | 1.11초 (95MB/s) |
| 키 입력이 되돌아오는 시간 (중앙값) | 8µs | 19µs |
| zsh 시작 (빈 설정, 가장 빠른 값) | 28.5ms | 32.1ms |
| 메모리 (새 프롬프트 / 스크롤백 10만 줄) | — | 4.5MB / 18MB |

tmux 안에서 Alt+Shift+C를 누른 뒤 팝업이 뜨기까지: 약 35ms(`tests/test-tmux-popup.sh`), 기록이 10만 줄인 pane에서도 약 20ms이고 기록은 약 0.2초 안에 이어 붙습니다.

## 알려진 제약

- 탭 문자는 공백으로 복사됩니다(tmux와 같음). 터미널 자체의 마우스 선택은 탭을 그대로 복사합니다.
- 줄 단위(V)로 복사하면 끝에 줄바꿈이 붙습니다(tmux와 같음).
- copy mode 안에서 Enter는 복사가 아니라 다음 줄로 이동합니다(iTerm2와 같음). 복사는 Alt+C, Ctrl+C, y로 합니다.
- iTerm2에서 Ctrl+C는 copy mode를 나가기만 하지만, 여기서는 PC 습관대로 복사하고 나갑니다(선택이 없으면 나가기만 합니다).
- tmux 팝업에서는 `[ ]`(프롬프트 이동)가 동작하지 않습니다. tmux가 프롬프트 표식을 `capture-pane`으로 넘겨주지 않기 때문입니다. tmux 자체 copy mode에서는 됩니다.
- tmux 팝업은 누른 순간의 pane을 보여 주고(tmux copy mode와 같음), 터미널 창 크기가 바뀌면 닫힙니다.
- 입력기가 Ctrl+Space를 한/영 전환에 쓰면 "선택 멈춤"이 동작하지 않습니다. Space를 다시 누르면 선택이 풀립니다.
- Alt+Shift+C는 중계기(또는 tmux)가 가져가므로, 그 안의 프로그램은 이 키를 받지 못합니다.
- Esc를 누른 직후 C를 아주 빠르게(같은 순간에 도착할 만큼) 치면 copy mode 키로 읽힐 수 있습니다. tmux도 같은 방식으로 Alt 키를 구분합니다.
- 화면 모델의 창 크기 변경 동작은 VTE(GNOME Terminal)에 맞췄습니다. 다른 터미널은 줄을 다시 접는 방식이 달라서, 창 크기를 바꾼 직후에는 copy mode 화면이 실제 화면과 조금 다를 수 있습니다. 화면이 다시 그려지거나 넘어가면 맞춰집니다.
- copy mode에 머무는 동안 프로그램 출력이 16MB를 넘게 쌓이면, 그 프로그램은 copy mode를 나갈 때까지 기다립니다.
- SSH로 접속한 원격 서버에서 tmux를 쓰면, 키는 로컬 중계기가 받습니다. 원격 tmux로 넘기려면 `passthrough = tmux, ssh`로 설정합니다(그러면 SSH 세션에서는 중계기의 copy mode를 쓰지 않습니다).
- SSH로 로그인한 셸은 감싸지 않습니다. 중계기는 터미널이 있는 쪽 컴퓨터에서 동작해야 하고, 거기서 원격 출력도 복사할 수 있습니다.
- xterm은 Alt가 ESC를 보내도록 설정해야 합니다(`XTerm*metaSendsEscape: true`). VS Code 터미널은 Alt+Shift+C가 VS Code 자체 단축키와 겹칩니다. xterm, Konsole, VS Code 터미널에서는 직접 확인하지 못했습니다.
- macOS에서 중계기는 컴파일 검사만 했고 실행해 보지 못했습니다. 기본 설치는 tmux 설정만 넣습니다.
