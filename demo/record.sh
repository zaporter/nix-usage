# Run with `nix run .#demo` from the repository root.
work=$(mktemp -d)
unset TMUX
export LC_ALL=C.UTF-8
mux() { tmux -u -S "$work/socket" -f /dev/null "$@"; }
trap 'mux kill-server 2>/dev/null || true; rm -f "$work"/{session.cast,demo.gif,socket}; rmdir "$work"' EXIT
mux new-session -d -x 72 -y 15 "$DEMO_TUI" --db "$DEMO_DB" tui --uid 1000

# Record complete ANSI screens on a fixed timeline, not the speed of the build
# machine. Keep the first frame useful as a standalone preview.
cast="$work/session.cast"
echo '{"version":2,"width":76,"height":19}' > "$cast"
frame() {
  local at=$1 step=$2 title=$3 expected=$4 screen
  shift 4
  if (( $# )); then mux send-keys "$@"; fi
  for ((i=0; i<100; i++)); do
    screen=$(mux capture-pane -ep)
    if [[ $screen == *"$expected"* ]]; then break; fi
    sleep 0.03
  done
  if [[ $screen != *"$expected"* ]]; then
    echo "Missing demo screen: $expected" >&2
    exit 1
  fi
  {
    printf '\033[?25l\033[0m\033[2J\033[H\r\n  \033[1;36mnix-usage\033[0m   %-53s\033[1;32m0%d / 03\033[0m\r\n\r\n' "$title" "$step"
    # Reset reverse video before drawing the left margin on the next line.
    printf '  %s' "${screen//$'\n'/$'\033[0m\r\n  '}"
  } | jq -Rsc --argjson at "$at" '[$at, "o", .]' >> "$cast"
}

frame 0.0  1 'Which tools do I run most?' 'ripgrep   49 runs'
frame 1.4  1 'Which tools do I run most?' 'git   33 runs' j
frame 2.0  1 'Which tools do I run most?' 'fd   20 runs' j
frame 2.7  2 'What launched ripgrep?' 'Parent xargs' 2
frame 4.3  2 'What launched ripgrep?' '/bin/xargs' j
frame 5.1  3 'Which tools went unused?' 'btop   No matching launches' 3 / d e m o Enter
frame 6.3  3 'Which tools went unused?' 'duf   No matching launches' j
frame 6.7  3 'Which tools went unused?' 'hyperfine   No matching launches' j

agg --quiet --font-dir "$DEMO_FONTS" --font-family 'JetBrains Mono' \
  --font-size 22 --line-height 1.32 --last-frame-duration 1.5 \
  --theme '101820,d5e4ed,101820,ff7676,a6e57d,ffc266,7daaff,ff91cb,53e2d0,d5e4ed,7190a3,ff7676,a6e57d,ffc266,7daaff,ff91cb,53e2d0,ffffff' \
  "$cast" "$work/demo.gif"
mv "$work/demo.gif" demo/nix-usage.gif
