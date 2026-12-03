# linux-terminal-copy-mode

Mac iTerm2의 Copy Mode(⇧⌘C)를 Linux 터미널에서 같은 키로 쓰는 설정입니다. 지금은 tmux와 WezTerm을 지원합니다. 마우스 없이 셸 출력을 키보드로 골라 시스템 클립보드에 복사합니다.

Mac의 ⌘ 자리(스페이스 바 바로 옆)는 PC 키보드에서 Alt입니다. 그래서 ⇧⌘C는 **Alt+Shift+C**, ⌘C는 **Alt+C**가 됩니다. macOS의 WezTerm에서는 ⇧⌘C와 ⌘C 그대로입니다.

## 키

키는 [iTerm2 Copy Mode 문서](https://iterm2.com/documentation-copymode.html)를 따릅니다.

| iTerm2 | Linux | 동작 |
|---|---|---|
| ⇧⌘C | Alt+Shift+C | copy mode 들어가기, 다시 누르면 나가기 |
| Space, v | 같음 | 글자 단위 선택 시작, 다시 누르면 선택 해제 |
| V / Ctrl+V | 같음 | 줄 / 사각 선택 |
| Ctrl+Space | 같음 | 선택 멈춤 |
| ⌘C, y, Ctrl+K | Alt+C, y, Ctrl+K | 복사하고 나가기 |
| Esc, q, Ctrl+C, Ctrl+G | 같음 | 나가기 |
| h j k l, 방향키 | 같음 | 한 칸 이동 |
| w b, Tab, ⇧Tab, ⌥←/→, ⌥B/F | 같음 (⌥ = Alt) | 단어 이동 |
| 0 ^ $, ⌥M | 같음 | 줄 처음, 들여쓰기 시작, 줄 끝 |
| Return | 같음 | 다음 줄 처음 |
| H M L, Ctrl+B/F, PgUp/PgDn, g G | 같음 | 화면·문서 이동 |
| [ ] | 같음 | 이전·다음 프롬프트 |
| o | 같음 | 선택의 반대쪽 끝으로 |

## 어디서 동작하나

- **tmux 안**: 어떤 터미널이든 동작합니다(GNOME Terminal 포함). tmux 스크롤백 전체에서 고를 수 있습니다.
- **WezTerm**: tmux 밖에서도 동작합니다. tmux가 실행 중인 탭에서 누르면 키를 tmux로 넘겨 tmux copy mode가 열립니다.
- **GNOME Terminal 자체(tmux 밖)**: 동작하지 않습니다. GNOME Terminal(VTE)에는 키보드 선택 기능도 확장 방법도 없습니다.

## 설치

### tmux (3.2 이상, `[ ]`와 커서 변경은 3.3 이상)

tmux.conf에 추가합니다.

```tmux
source-file /path/to/iterm2-copy-mode/tmux/copy-mode.conf
```

복사한 내용은 `copy-command`로 갑니다. 기본으로 `wl-copy`(Wayland), `xclip`·`xsel`(X11), `pbcopy`(macOS) 중 먼저 찾은 것을 씁니다. 다른 명령을 쓰려면 위 줄 다음에 지정합니다.

```tmux
set -s copy-command 'wl-copy'
```

### WezTerm

`wezterm/iterm2_copy_mode.lua`를 `wezterm.lua` 옆에 두고, 설정 마지막에서 불러옵니다. 예시는 `wezterm/example.lua`에 있습니다.

```lua
require('iterm2_copy_mode').apply(config)
```

### 프롬프트 표식 (`[ ]` 이동용)

셸이 OSC 133으로 프롬프트 위치를 알려야 `[ ]`가 동작합니다. powerlevel10k라면 다음 한 줄로 됩니다.

```zsh
typeset -g POWERLEVEL9K_TERM_SHELL_INTEGRATION=true
```

## 커서

- **tmux**: copy mode 동안 커서가 주황색 깜빡이는 밑줄로 바뀌고, 나오면 원래대로 돌아옵니다. 바꾸려면 `@copy_mode_cursor_style`(예: `bar`, `blinking-block`)과 `@copy_mode_cursor_colour`를 설정합니다.
- **WezTerm**: copy mode 커서 모양은 WezTerm이 블록으로 고정하므로, 색(주황)으로만 구분합니다. 색은 모듈의 `cursor_colour`로 바꿉니다.

## 테스트

```sh
bash tests/test-tmux-copy-mode.sh     # 임시 tmux 서버와 가짜 클립보드로 실제 키 입력 검증
bash tests/test-wezterm-copy-mode.sh  # wezterm show-keys로 키 설정 검증 (wezterm이 없으면 SKIP)
```

tmux 테스트는 따로 띄운 tmux 서버에서 돌기 때문에, 쓰고 있는 세션이나 클립보드를 건드리지 않습니다.

## 알려진 제약

- tmux는 Alt+Shift+C를 가져가므로, tmux 안의 프로그램은 이 키를 받지 못합니다.
- copy mode 안에서 Enter는 복사가 아니라 다음 줄로 이동합니다(iTerm2와 같음). 복사는 y나 Alt+C로 합니다.
- 입력기가 Ctrl+Space를 한/영 전환에 쓰면 "선택 멈춤"이 동작하지 않습니다. 이때는 Space를 다시 눌러 선택을 풉니다.
- WezTerm에서는 대문자 W/B(공백 기준 단어 이동)가 없습니다.

같은 설정이 [leekyungmoon/dotfiles](https://github.com/leekyungmoon/dotfiles)의 `tmux/copy-mode.conf`, `config/wezterm/iterm2_copy_mode.lua`에도 들어 있습니다.
