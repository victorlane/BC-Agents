#!/usr/bin/env bash
# Integration smoke test: dedicated socket + temporary BCA_HOME, fake agents; never touches the real claude/codex or the default tmux.
set -u
cd "$(dirname "$0")/.."
BIN="${BCA_BIN:-$PWD/target/release/bca}"
[ -x "$BIN" ] || { echo "Run cargo build --release first"; exit 1; }

export BCA_SOCKET=bca-smoke
TMP="$(mktemp -d /tmp/bca-smoke.XXXXXXXX)" || exit 1
# tmux's Unix socket paths must be short. A private parent also isolates parallel smoke runs.
export TMUX_TMPDIR="$TMP"
export BCA_HOME="$TMP/home"
TMUX_BIN="${BCA_TMUX:-/opt/homebrew/bin/tmux}"
T() { "$TMUX_BIN" -L "$BCA_SOCKET" "$@"; }
# The sidebar refreshes only while its page is shown in some terminal, so inspecting it needs a real attached client:
# a pane of a second tmux server acts as the "terminal" and runs a client attached to the smoke server.
OUTER() { "$TMUX_BIN" -L bca-smoke-outer -f /dev/null "$@"; }
attach_client() { OUTER kill-server 2>/dev/null; OUTER new-session -d -x 160 -y 40 "env TMUX= '$TMUX_BIN' -L '$BCA_SOCKET' attach"; sleep 1; }
cleanup() { OUTER kill-server 2>/dev/null; T kill-server 2>/dev/null; rm -rf "$TMP"; }
trap cleanup EXIT

fail=0
ok()   { echo "ok   - $1"; }
bad()  { echo "FAIL - $1"; fail=1; }
check() { # check <description> <command...>
  local desc="$1"; shift
  if "$@"; then ok "$desc"; else bad "$desc"; fi
}
wait_for() { # wait_for <description> <command...>, up to 10 seconds
  local desc="$1"; shift
  for _ in $(seq 1 50); do "$@" && { ok "$desc"; return; }; sleep 0.2; done
  bad "$desc"
}
ls_has() { "$BIN" ls | grep -q "$1"; }

# Fake claude / codex: record arguments and environment, then hang
mkdir -p "$TMP/bin" "$TMP/rec"
for prog in claude codex; do
  cat > "$TMP/bin/$prog" <<SH
#!/bin/sh
{ for a in "\$@"; do printf '%s\n' "\$a"; done; } > "$TMP/rec/$prog.args"
env > "$TMP/rec/$prog.env"
sleep 600
SH
  chmod +x "$TMP/bin/$prog"
done
export PATH="$TMP/bin:$PATH"
# Simulate being started from inside a Claude Code / Codex session: these variables must not leak into agents
export CLAUDECODE=1 CLAUDE_CODE_CHILD_SESSION=1 CODEX_THREAD_ID=abc CODEX_HOME="$TMP/codex-home"

DIR="$TMP/x/ü ö"
mkdir -p "$DIR"

echo "== No agents"
"$BIN" ls | grep -q "No agents yet" && ok "empty list hint" || bad "empty list hint"

echo "== Start a fake agent (directory with non-ASCII characters and a space)"
"$BIN" new sh "$DIR" -- -c 'sleep 600'
check "ls shows sh running" ls_has "^sh .*running"
PANE="$(python3 -c "import json,sys;print(json.load(open('$BCA_HOME/agents/sh.json'))['pane_id'])")"
WIN="$(python3 -c "import json,sys;print(json.load(open('$BCA_HOME/agents/sh.json'))['window_id'])")"
check "pane directory is the non-ASCII directory with a space" bash -c "[ \"\$('$TMUX_BIN' -L $BCA_SOCKET display-message -p -t '$PANE' '#{pane_current_path}')\" = \"\$(cd '$DIR' && pwd -P)\" ]"
check "window has a sidebar pane (2 panes)" bash -c "[ \"\$('$TMUX_BIN' -L $BCA_SOCKET list-panes -t '$WIN' | wc -l | tr -d ' ')\" = 2 ]"
check "agent file has the right directory" grep -q 'ü ö' "$BCA_HOME/agents/sh.json"

echo "== Simulated hook"
BCA_ID=sh "$BIN" hook claude PermissionRequest < /dev/null > "$TMP/hook.out" 2>&1
check "hook prints nothing" bash -c "[ ! -s '$TMP/hook.out' ]"
check "ls shows needs approval" ls_has "^sh .*needs approval"

echo "== Sidebar rendering"
SIDE="$(T list-panes -t "$WIN" -F '#{pane_id} #{pane_current_command}' | awk '$2=="bca"{print $1}' | head -1)"
attach_client
T select-window -t "$WIN"
sleep 2
CAP="$(T capture-pane -p -t "$SIDE")"
echo "$CAP" | sed 's/^/  | /'
check "sidebar title" bash -c "echo '$CAP' | grep -q bca"
check "sidebar shows agent name and status" bash -c "echo '$CAP' | grep -q 'needs approval'"

echo "== Another agent in the same directory -> name gets a suffix"
"$BIN" new sh "$DIR" -- -c 'sleep 600'
check "sh-2 appears" ls_has "^sh-2 "

echo "== Fake claude: hooks file and arguments"
"$BIN" new claude "$DIR"
wait_for "fake claude received arguments" test -f "$TMP/rec/claude.args"
check "passes --settings" grep -qx -- '--settings' "$TMP/rec/claude.args"
check "settings points at claude-hooks.json" grep -qx "$BCA_HOME/claude-hooks.json" "$TMP/rec/claude.args"
check "BCA_ID passed through" grep -q '^BCA_ID=claude$' "$TMP/rec/claude.env"
check "TMUX_PANE passed through" grep -q '^TMUX_PANE=%' "$TMP/rec/claude.env"
check "CLAUDECODE cleared" bash -c "! grep -q '^CLAUDECODE=' '$TMP/rec/claude.env'"
check "CLAUDE_CODE_* cleared" bash -c "! grep -q '^CLAUDE_CODE_' '$TMP/rec/claude.env'"
check "CODEX_THREAD_ID cleared" bash -c "! grep -q '^CODEX_THREAD_ID=' '$TMP/rec/claude.env'"
check "CODEX_HOME kept" grep -q "^CODEX_HOME=$TMP/codex-home\$" "$TMP/rec/claude.env"
HOOK_CMD="$(python3 -c "import json;print(json.load(open('$BCA_HOME/claude-hooks.json'))['hooks']['Stop'][0]['hooks'][0]['command'])")"
BCA_ID=claude sh -c "$HOOK_CMD" < /dev/null
check "Stop command from the hooks file works" ls_has "^claude .*needs reply"

echo "== Fake codex: seven -c overrides"
"$BIN" new codex "$DIR"
wait_for "fake codex received arguments" test -f "$TMP/rec/codex.args"
check "seven -c" bash -c "[ \"\$(grep -cx -- '-c' '$TMP/rec/codex.args')\" = 7 ]"
check "first override is SessionStart" bash -c "sed -n 2p '$TMP/rec/codex.args' | grep -q '^hooks.SessionStart='"
check "keeps the Codex hook trust check" bash -c "! grep -q 'bypass-hook-trust' '$TMP/rec/codex.args'"

echo "== Kill the agent process"
PID="$(T display-message -p -t "$PANE" '#{pane_pid}')"
kill -9 "$PID"
wait_for "ls shows sh exited" ls_has "^sh .*exited"

echo "== Missing directory"
"$BIN" new sh "$TMP/missing" 2> "$TMP/err.txt"; rc=$?
check "non-zero exit code" test "$rc" -ne 0
check "error says the directory is not usable" grep -q 'is not usable' "$TMP/err.txt"

echo "== jump"
"$BIN" jump
check "jump succeeds" test $? -eq 0

# ---------------------------------------------------------------- v1.1
jf() { python3 -c "import json;print(json.load(open('$BCA_HOME/agents/$1.json'))['$2'])"; } # jf <agent> <field>
win_of() { T display-message -p -t "$1" '#{window_id}'; }
opt() { T show-options -p -v -t "$1" @bca_status; }
sidebar_of() { T list-panes -t "$1" -F '#{pane_index} #{pane_id}' | awk '$1==0{print $2}'; }
pane_info() { T display-message -p -t "$1" "$2"; }
has_window() { T list-windows -F '#{window_id}' | grep -qx "$1"; }
has_pane() { T list-panes -a -F '#{pane_id}' | grep -qx "$1"; }
not() { ! "$@"; }
same_row_right_of() { # same_row_right_of <right pane> <left pane>
  [ "$(pane_info "$1" '#{pane_left}')" -gt "$(pane_info "$2" '#{pane_left}')" ] && [ "$(pane_info "$1" '#{pane_top}')" = "$(pane_info "$2" '#{pane_top}')" ]
}
same_column_below() { # same_column_below <lower pane> <upper pane>
  [ "$(pane_info "$1" '#{pane_top}')" -gt "$(pane_info "$2" '#{pane_top}')" ] && [ "$(pane_info "$1" '#{pane_left}')" = "$(pane_info "$2" '#{pane_left}')" ]
}
within_one() { # within_one <format> <pane> <pane>: the two values differ by at most 1
  local a b; a="$(pane_info "$2" "$1")"; b="$(pane_info "$3" "$1")"
  [ $((a - b)) -le 1 ] && [ $((b - a)) -le 1 ]
}
refuses() { # refuses <pane on the page> <error text> <act args...>: act fails and the error contains the text
  local pane="$1" word="$2"; shift 2
  local err; err="$(TMUX_PANE="$(sidebar_of "$(win_of "$pane")")" "$BIN" act "$@" 2>&1 >/dev/null)"; local rc=$?
  [ "$rc" -ne 0 ] && echo "$err" | grep -q "$word"
}
sidebar_bca() { [ "$(T list-panes -t "$1" | wc -l | tr -d ' ')" = 2 ] && [ "$(pane_info "$(sidebar_of "$1")" '#{pane_current_command}')" = bca ]; }
TMUXVAR="$(T display-message -p '#{socket_path},#{pid},0')"
hook_as() { # hook_as <agent> <event> [stdin]: run the hook with TMUX/TMUX_PANE set, as inside a real agent
  printf '%s' "${3:-}" | BCA_ID="$1" TMUX="$TMUXVAR" TMUX_PANE="$(jf "$1" pane_id)" "$BIN" hook claude "$2"
}
act_in() { # act_in <any pane on the page> <action...>: as if the user is viewing that page
  local pane="$1"; shift
  TMUX_PANE="$(sidebar_of "$(win_of "$pane")")" "$BIN" act "$@"
}

echo "== v1.1: pane options, tab bar dots, tally"
mkdir -p "$TMP/pa" "$TMP/pb" "$TMP/pc"
"$BIN" new sh "$TMP/pa" -- -c 'sleep 600'
"$BIN" new sh "$TMP/pb" -- -c 'sleep 600'
A=sh-pa; B=sh-pb
PA="$(jf $A pane_id)"; PB="$(jf $B pane_id)"
check "for a command without hooks, new sets @bca_status to running" test "$(opt "$PA")" = running
check "recent.json recorded the directory" grep -q '/pb"' "$BCA_HOME/recent.json"
hook_as $A PermissionRequest > "$TMP/hook2.out" 2>&1
check "hook with TMUX set prints nothing either" bash -c "[ ! -s '$TMP/hook2.out' ]"
check "hook sets @bca_status to needs_approval" test "$(opt "$PA")" = needs_approval
hook_as $A PostToolUse; check "running after approval" test "$(opt "$PA")" = running
hook_as $A PermissionRequest
hook_as $B Stop
check "B becomes needs_reply" test "$(opt "$PB")" = needs_reply
FMT_A="$(T display-message -p -t "$PA" '#{T:window-status-format}')"
FMT_B="$(T display-message -p -t "$PB" '#{T:window-status-format}')"
echo "  | A tab: $FMT_A"; echo "  | B tab: $FMT_B"
check "needs approval is a yellow dot plus page name" bash -c "[ \"\$1\" = '#[fg=yellow]●#[fg=colour244] sh-pa' ]" _ "$FMT_A"
check "needs reply is a blue dot plus page name" bash -c "[ \"\$1\" = '#[fg=brightblue]●#[fg=colour244] sh-pb' ]" _ "$FMT_B"
TALLY="$("$BIN" tally)"
echo "  | tally: $TALLY"
check "tally has 1 needing approval, 2 needing a reply (sh-pb and the fake claude above)" bash -c "[ \"\$1\" = '#[fg=yellow]Needs approval 1#[default]  #[fg=brightblue]Needs reply 2#[default]' ]" _ "$TALLY"
check "tmux can expand status-right" bash -c "T() { '$TMUX_BIN' -L $BCA_SOCKET \"\$@\"; }; T show-options -gv status-right | grep -q 'tally'"

echo "== v1.1: place to the right"
OLD_WB="$(win_of "$PB")"
act_in "$PA" right $B
check "B pane moved into the A window" test "$(win_of "$PB")" = "$(win_of "$PA")"
check "old B window is gone" not has_window "$OLD_WB"
check "page name is sh-pa + sh-pb" test "$(pane_info "$PA" '#{window_name}')" = "sh-pa + sh-pb"
check "B is right of A, same row" same_row_right_of "$PB" "$PA"
SIDE_A="$(sidebar_of "$(win_of "$PA")")"
check "sidebar is still 32 columns" test "$(pane_info "$SIDE_A" '#{pane_width}')" = 32
FMT_J="$(T display-message -p -t "$PA" '#{T:window-status-format}')"
echo "  | tab after joining: $FMT_J"
check "two dots on one page, names joined" bash -c "[ \"\$1\" = '#[fg=yellow]●#[fg=brightblue]●#[fg=colour244] sh-pa + sh-pb' ]" _ "$FMT_J"
check "already on this page -> error, nothing moves" refuses "$PA" "Already on this page" right $B

echo "== v1.1: even layout"
T resize-pane -t "$PA" -x 20
act_in "$PA" even $A
WA="$(pane_info "$PA" '#{pane_width}')"; WB="$(pane_info "$PB" '#{pane_width}')"
echo "  | A width ${WA}, B width ${WB}"
check "pane widths differ by at most 1" within_one '#{pane_width}' "$PA" "$PB"
check "sidebar still 32 columns after even" test "$(pane_info "$SIDE_A" '#{pane_width}')" = 32

echo "== v1.1: own page"
act_in "$PA" own $B
check "B has its own window" test "$(win_of "$PB")" != "$(win_of "$PA")"
check "A page name is back to sh-pa" test "$(pane_info "$PA" '#{window_name}')" = "sh-pa"
check "B page name is sh-pb" test "$(pane_info "$PB" '#{window_name}')" = "sh-pb"
check "B window has a sidebar on the left (2 panes, pane 0 is bca)" sidebar_bca "$(win_of "$PB")"
check "already on its own page -> error" refuses "$PB" "Already on its own page" own $B

echo "== v1.1: place below, then close one"
act_in "$PA" below $B
check "B is below A" same_column_below "$PB" "$PA"
act_in "$PA" even $A
check "stacked pane heights differ by at most 1" within_one '#{pane_height}' "$PA" "$PB"
act_in "$PA" close $B
check "B pane is gone after close" not has_pane "$PB"
check "B file is deleted after close" test ! -e "$BCA_HOME/agents/$B.json"
check "page name is back to sh-pa after close" test "$(pane_info "$PA" '#{window_name}')" = "sh-pa"
check "A is still alive" bash -c "$BIN ls | grep -q '^sh-pa '"
"$BIN" new sh "$TMP/pc" -- -c 'sleep 600'
PC="$(jf sh-pc pane_id)"; WC="$(win_of "$PC")"
act_in "$PA" close sh-pc
check "closing an agent alone on its page removes the page" not has_window "$WC"

echo "== v1.1: jump follows the position in tmux"
HOME_WIN="$(T list-windows -F '#{window_id} #{window_name}' | awk '$2=="home"{print $1}')"
T select-window -t "$HOME_WIN"
act_in "$PA" jump $A
check "jump switches to the A window" test "$(T display-message -p -t bca: '#{window_id}')" = "$(win_of "$PA")"

echo "== v1.1: join the home page (shell only), then split back out"
HOME_SIDE="$(sidebar_of "$HOME_WIN")"
act_in "$(T list-panes -t "$HOME_WIN" -F '#{pane_index} #{pane_id}' | awk '$1==1{print $2}')" right $A
check "A moved into the home page" test "$(win_of "$PA")" = "$HOME_WIN"
check "home page name became sh-pa" test "$(pane_info "$PA" '#{window_name}')" = "sh-pa"
check "A is right of the home shell" same_row_right_of "$PA" "$(T list-panes -t "$HOME_WIN" -F '#{pane_index} #{pane_id}' | awk '$1==1{print $2}')"
act_in "$PA" own $A
check "A is no longer on the home page after splitting out" test "$(win_of "$PA")" != "$HOME_WIN"
check "home page name is back to home" test "$(pane_info "$HOME_SIDE" '#{window_name}')" = "home"

echo "== v1.1: resume a session"
check "still running -> resume refused" refuses "$PA" "is still running" resume $A
kill -9 "$(pane_info "$PA" '#{pane_pid}')"
wait_for "A process died, shows exited" ls_has "^sh-pa .*exited"
act_in "$PA" resume $A
wait_for "A runs again after resume" ls_has "^sh-pa .*running"
check "pane_id unchanged" test "$(jf $A pane_id)" = "$PA"
check "pane is no longer dead" test "$(pane_info "$PA" '#{pane_dead}')" = 0
check "agent file status back to starting" test "$(jf $A status)" = starting
check "@bca_status is running after resume (command without hooks)" test "$(opt "$PA")" = running

echo "== v1.1: resume opens a new page when the pane is gone"
mkdir -p "$TMP/pd"
"$BIN" new sh "$TMP/pd" -- -c 'sleep 600'
PD_OLD="$(jf sh-pd pane_id)"
T kill-window -t "$(win_of "$PD_OLD")"
check "pane gone, ls shows exited" ls_has "^sh-pd .*exited"
act_in "$PA" resume sh-pd
check "new pane opened, pane_id changed" test "$(jf sh-pd pane_id)" != "$PD_OLD"
check "new pane is running" ls_has "^sh-pd .*running"
check "new pane @bca_status is running (command without hooks)" test "$(opt "$(jf sh-pd pane_id)")" = running

echo "== v1.1: fake claude resumes with session_id"
hook_as claude SessionStart '{"session_id":"sess-123"}'
check "session_id recorded" test "$(jf claude session_id)" = sess-123
CPANE="$(jf claude pane_id)"
kill -9 "$(pane_info "$CPANE" '#{pane_pid}')"
wait_for "fake claude shows exited" ls_has "^claude .*exited"
rm -f "$TMP/rec/claude.args"
act_in "$CPANE" resume claude
wait_for "fake claude received arguments again" test -f "$TMP/rec/claude.args"
check "passes --resume sess-123" bash -c "grep -qx -- '--resume' '$TMP/rec/claude.args' && grep -qx 'sess-123' '$TMP/rec/claude.args'"
check "still passes --settings" grep -qx -- '--settings' "$TMP/rec/claude.args"
check "claude pane_id unchanged" test "$(jf claude pane_id)" = "$CPANE"

echo "== v1.1: fake codex given a turn without session_id resumes with --last"
# A conversation never given a turn starts fresh instead; a prompt whose hook names no session marks it prompted.
hook_as codex UserPromptSubmit '{}'
XPANE="$(jf codex pane_id)"
kill -9 "$(pane_info "$XPANE" '#{pane_pid}')"
wait_for "fake codex shows exited" ls_has "^codex .*exited"
rm -f "$TMP/rec/codex.args"
act_in "$XPANE" resume codex
wait_for "fake codex received arguments again" test -f "$TMP/rec/codex.args"
check "first argument is resume" bash -c "[ \"\$(sed -n 1p '$TMP/rec/codex.args')\" = resume ]"
check "still seven -c" bash -c "[ \"\$(grep -cx -- '-c' '$TMP/rec/codex.args')\" = 7 ]"
check "last argument is --last" bash -c "[ \"\$(tail -n 1 '$TMP/rec/codex.args')\" = '--last' ]"

echo "== v1.1: SessionEnd turns the dot to exited"
hook_as sh-2 SessionEnd
check "@bca_status is exited" test "$(opt "$(jf sh-2 pane_id)")" = exited

echo "== Own worktree: new in a Git project works on a branch of its own; --here in the project itself"
REPO="$TMP/repo"
mkdir -p "$REPO" "$TMP/origin.git"
G() { git -C "$1" -c user.name=t -c user.email=t@t -c commit.gpgsign=false "${@:2}"; }
git -C "$TMP/origin.git" init -q --bare -b main
git -C "$REPO" init -q -b main
echo one > "$REPO/a.txt"
G "$REPO" add . && G "$REPO" commit -qm start && G "$REPO" remote add origin "$TMP/origin.git"
"$BIN" new sh "$REPO" --task 'Smoke Test' -- -c 'sleep 600'
WT="$TMP/repo-wt/smoke-test-sh-repo"
check "worktree created" test -d "$WT"
check "on its own branch" test "$(git -C "$WT" branch --show-current)" = bca/smoke-test/sh-repo
check "the record's folder is the worktree" grep -q 'repo-wt/smoke-test-sh-repo' "$BCA_HOME/agents/sh-repo.json"
wait_for "the pane runs in the worktree" bash -c "[ \"\$('$TMUX_BIN' -L $BCA_SOCKET display-message -p -t '$(jf sh-repo pane_id)' '#{pane_current_path}')\" = \"\$(cd '$WT' && pwd -P)\" ]"
check "bca git status sees its own worktree" bash -c "'$BIN' git status sh-repo | grep -q 'Its own worktree'"
echo two > "$WT/b.txt"
git -C "$WT" config user.name t; git -C "$WT" config user.email t@t; git -C "$WT" config commit.gpgsign false
check "bca git commit" bash -c "'$BIN' git commit sh-repo -m 'Add b' | grep -q 'Committed'"
check "one commit ahead of main" bash -c "'$BIN' git status sh-repo | grep -q '1 ahead of main, 0 behind'"
check "bca git push to the local origin" bash -c "'$BIN' git push sh-repo >/dev/null && git -C '$TMP/origin.git' rev-parse -q --verify refs/heads/bca/smoke-test/sh-repo >/dev/null"
check "without gh, pr says why" bash -c "BCA_GH='$TMP/no-gh' '$BIN' git pr sh-repo 2>&1 | grep -q 'not installed'"
"$BIN" new sh "$REPO" --here -- -c 'sleep 600'
check "--here keeps the project folder" grep -q "\"cwd\": \"$(cd "$REPO" && pwd -P)\"" "$BCA_HOME/agents/sh-repo-2.json"
check "--here made no second worktree" test "$(ls "$TMP/repo-wt" | wc -l | tr -d ' ')" = 1

echo "== Changes: a snapshot when a turn ends, bca changes and bca review"
turns_of() { git -C "$WT" for-each-ref "refs/bca/turns/$1/" | wc -l | tr -d ' '; }
echo three > "$WT/c.txt"
hook_as sh-repo UserPromptSubmit '{}'
hook_as sh-repo Stop '{}'
wait_for "the turn's snapshot is recorded" bash -c "git -C '$WT' for-each-ref refs/bca/turns/sh-repo/ | grep -q ."
check "the checkout is untouched" test "$(git -C "$WT" status --porcelain)" = "?? c.txt"
check "bca changes lists the turn" bash -c "'$BIN' changes sh-repo | grep -q '^Turn 1.*2 files, +2 -0'"
check "bca changes --turn last shows its diff" bash -c "'$BIN' changes sh-repo --turn last | grep -qx '+three'"
check "bca changes --branch has the commit and the new file" bash -c "'$BIN' changes sh-repo --branch --stat > '$TMP/branch.txt' && grep -q 'b.txt' '$TMP/branch.txt' && grep -q 'c.txt' '$TMP/branch.txt' && grep -q 'against main' '$TMP/branch.txt'"
hook_as sh-repo UserPromptSubmit '{}'
hook_as sh-repo Stop '{}'
sleep 2
check "a turn that changed nothing records nothing" test "$(turns_of sh-repo)" = 1
check "bca review checks its comments" bash -c "'$BIN' review sh-repo --comment 'c.txt: no line' 2>&1 | grep -q 'is not file:line'"
check "bca review --sign needs --approve" bash -c "'$BIN' review sh-repo --sign 2>&1 | grep -q 'add --approve'"
check "bca review goes only to agents with an inbox" bash -c "'$BIN' review sh-repo --comment 'c.txt:1: why three?' 2>&1 | grep -q 'Only Claude and Codex'"

echo "== MCP servers and task sources (fake stdio MCP server)"
FAKE_MCP="$PWD/tests/fixtures/fake-mcp-server.sh"
MDIR="$TMP/mcp-project"
mkdir -p "$MDIR" "$TMP/claude-config"
echo '{"mcpServers":{"from-claude":{"command":"claude-own-mcp"}}}' > "$TMP/claude-config/.claude.json"
mkdir -p "$CODEX_HOME"
printf '[mcp_servers.from-codex]\nurl = "https://codex.example/mcp"\n' >> "$CODEX_HOME/config.toml"
check "bca mcp add (stdio, every project)" bash -c "'$BIN' mcp add tracker --all --env FAKE_MCP_LOG='$TMP/mcp-calls.log' -- /bin/sh '$FAKE_MCP' | grep -q 'Added tracker'"
check "bca mcp add (http, this project)" bash -c "cd '$MDIR' && '$BIN' mcp add docs --header 'Authorization: Bearer \${SMOKE_DOCS_KEY}' https://docs.example/mcp | grep -q 'Added docs'"
check "mcp.json is the owner's only" test "$(stat -f %Lp "$BCA_HOME/mcp.json" 2>/dev/null || stat -c %a "$BCA_HOME/mcp.json")" = 600
CLAUDE_CONFIG_DIR="$TMP/claude-config" "$BIN" mcp list --project "$MDIR" > "$TMP/mcp-list.txt"
check "bca mcp list shows BC Agents' servers" bash -c "grep -q '^  tracker  /bin/sh' '$TMP/mcp-list.txt' && grep -q '^  docs  https://docs.example/mcp  (headers: Authorization)' '$TMP/mcp-list.txt'"
check "bca mcp list shows the agents' own servers read-only" bash -c "grep -q 'from-claude  claude-own-mcp  \[Claude Code' '$TMP/mcp-list.txt' && grep -q 'from-codex  https://codex.example/mcp  \[Codex' '$TMP/mcp-list.txt'"
check "bca mcp list never shows a header value" bash -c "! grep -q 'Bearer' '$TMP/mcp-list.txt'"
check "bca mcp test starts the server and lists its tools" bash -c "'$BIN' mcp test tracker | grep -q '^  update_task_status'"
check "bca mcp test of a missing key names the variable" bash -c "'$BIN' mcp test docs 2>&1 | grep -q 'SMOKE_DOCS_KEY is not set'"
check "bca mcp disable for one project" bash -c "cd '$MDIR' && '$BIN' mcp disable tracker | grep -q 'is off in'"
check "bca mcp enable again" bash -c "cd '$MDIR' && '$BIN' mcp enable tracker | grep -q 'is on in'"
rm -f "$TMP/rec/claude.args"
SMOKE_DOCS_KEY=k-123 "$BIN" new claude "$MDIR" --here >/dev/null
wait_for "a new claude gets the MCP servers" grep -qx -- '--mcp-config' "$TMP/rec/claude.args"
check "--mcp-config has the stdio and http servers, the key filled in" bash -c "grep -q '\"tracker\":{' '$TMP/rec/claude.args' && grep -q 'Bearer k-123' '$TMP/rec/claude.args'"
check "bca source add --kaneo on the server" bash -c "'$BIN' source add work --kaneo --server tracker --project-id p-9 | grep -q 'Added work (Kaneo)'"
check "bca source list" bash -c "'$BIN' source list | grep -q 'work  Kaneo (MCP server tracker); every project'"
check "bca source items lists the open items" bash -c "'$BIN' source items work --dir '$MDIR' > '$TMP/items.txt' && grep -q 't1  \[to-do\]  Fix login  @victor' '$TMP/items.txt' && ! grep -q 'Old work' '$TMP/items.txt'"
check "bca source items filters by assignee" bash -c "'$BIN' source items work --assignee ana --dir '$MDIR' | grep -q 'Write docs' && ! '$BIN' source items work --assignee ana --dir '$MDIR' | grep -q 'Fix login'"
check "the list tool got the Kaneo project" grep -q '"projectId":"p-9"' "$TMP/mcp-calls.log"
check "bca source start starts a conversation on the item" bash -c "'$BIN' source start work t1 --dir '$MDIR' > '$TMP/start.txt' 2>&1 && grep -q '^Started claude.* on work t1' '$TMP/start.txt' && grep -q 'work t1: moved it to in-progress, commented.' '$TMP/start.txt'"
check "the item moved to in-progress with a comment" bash -c "grep -q '\"status\":\"in-progress\"' '$TMP/mcp-calls.log' && grep -q 'create_task_comment' '$TMP/mcp-calls.log'"
check "its first message waits with the item's text" bash -c "grep -q '^# Fix login' '$BCA_HOME'/sources/pending/claude*.txt"
check "the link back is recorded" grep -q '"item": "t1"' "$BCA_HOME/sources/started.json"
check "bca mcp remove" bash -c "'$BIN' mcp remove docs | grep -q 'Removed docs' && ! grep -q '\"docs\"' '$BCA_HOME/mcp.json'"
echo "== Goals: bca goal new --no-review with a fake planner and a fake /goal agent"
# From here on a fake claude answers the planner brief with plan.json, and each /goal with the file it names, a
# transcript holding Claude Code's met goal_status entry, and the hooks of one turn.
GREPO="$TMP/goalrepo"
mkdir -p "$GREPO"
git -C "$GREPO" init -q -b main
echo hello > "$GREPO/README.md"
G "$GREPO" add . && G "$GREPO" commit -qm start
cat > "$TMP/goalplan.json" <<'JSON'
{"subgoals":[
 {"id":"one","title":"File one","condition":"create one.txt","check":"test -f one.txt"},
 {"id":"two","title":"File two","condition":"create two.txt","check":"test -f one.txt && test -f two.txt","depends_on":["one"]}
],"check":"test -f two.txt"}
JSON
cat > "$TMP/bin/claude" <<SH
#!/bin/sh
# Records its arguments like the first fake claude, for the checks after this section.
printf '%s\n' "\$@" > '$TMP/rec/claude.args'
hook() { printf '%s' "\$2" | '$BIN' hook claude "\$1"; }
hook SessionStart "{\"session_id\":\"s-\$BCA_ID\",\"source\":\"startup\"}"
while IFS= read -r line; do
  plan=\$(printf '%s' "\$line" | sed -n 's/^Write the plan as JSON to \(.*\) in exactly this shape:\$/\1/p')
  if [ -n "\$plan" ]; then
    hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"; cp '$TMP/goalplan.json' "\$plan"; hook Stop "{\"session_id\":\"s-\$BCA_ID\"}"; continue
  fi
  file=\$(printf '%s' "\$line" | sed -n 's/^\/goal create \([a-z.]*\).*/\1/p')
  if [ -n "\$file" ]; then
    hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"
    echo done > "\$file"
    t='$TMP'/"\$BCA_ID.jsonl"
    echo '{"type":"attachment","attachment":{"type":"goal_status","met":false,"sentinel":true}}' >> "\$t"
    echo '{"type":"attachment","attachment":{"type":"goal_status","met":true,"reason":"exists"}}' >> "\$t"
    hook Stop "{\"session_id\":\"s-\$BCA_ID\",\"transcript_path\":\"\$t\"}"
  fi
done
SH
chmod +x "$TMP/bin/claude"
GOAL_ID="$(cd "$GREPO" && "$BIN" goal new --no-review --parallel 2 'Make files one and two')"
check "goal new prints the run id" test -n "$GOAL_ID"
check "the run folder has state.json" test -f "$BCA_HOME/goal-runs/$GOAL_ID/state.json"
goal_state() { python3 -c "import json;print(json.load(open('$BCA_HOME/goal-runs/$GOAL_ID/state.json'))['state'])"; }
for _ in $(seq 1 150); do [ "$(goal_state)" = finished ] && break; sleep 0.2; done
check "the goal finished" test "$(goal_state)" = finished
GBRANCH="$(python3 -c "import json;print(json.load(open('$BCA_HOME/goal-runs/$GOAL_ID/state.json'))['run_branch'])")"
check "the run branch has both sub-goals merged" bash -c "git -C '$GREPO' show '$GBRANCH:one.txt' >/dev/null && git -C '$GREPO' show '$GBRANCH:two.txt' >/dev/null"
check "the project checkout stays on main" test "$(git -C "$GREPO" branch --show-current)" = main
check "bca goal status lists it" bash -c "'$BIN' goal status | grep -q \"^$GOAL_ID	finished	2/2\""
check "bca goal status shows the journal" bash -c "'$BIN' goal status '$GOAL_ID' | grep -q 'Final check passed'"
check "bca goal retry refuses a done sub-goal" bash -c "'$BIN' goal retry '$GOAL_ID' one 2>&1 | grep -q 'only a blocked or skipped'"

echo "== Automations and custom bots (fake agents; the app delivers prompts, so they wait here)"
ADIR="$TMP/auto-project"
mkdir -p "$ADIR"
check "the built-in Daily Analysis is listed, off" bash -c "'$BIN' automation list | grep -q '^daily-analysis  Daily Analysis  \[off\]  built in'"
check "the built-in cannot be removed" bash -c "'$BIN' automation remove daily-analysis 2>&1 | grep -q 'built in'"
check "bca automation add with a schedule" bash -c "'$BIN' automation add 'Morning check' --at 09:30 --new claude --project '$ADIR' --prompt 'Check the build of {date}' | grep -q '^Added morning-check'"
check "it is listed with its schedule and next run" bash -c "'$BIN' automation list > '$TMP/auto-list.txt' && grep -A4 '^morning-check' '$TMP/auto-list.txt' | grep -q 'when: Every day at 09:30' && grep -A4 '^morning-check' '$TMP/auto-list.txt' | grep -q 'next: 20'"
check "a command outside the allowlist is refused" bash -c "'$BIN' automation add Clicker --command 'computer click' 2>&1 | grep -q 'cannot be run by an automation'"
rm -f "$TMP/rec/claude.args"
"$BIN" automation run morning-check > "$TMP/auto-run.txt" 2>&1
AUTO_AGENT="$(sed -n 's/^Started //p' "$TMP/auto-run.txt")"
check "bca automation run starts a conversation" test -n "$AUTO_AGENT"
wait_for "the fake claude was launched" test -f "$TMP/rec/claude.args"
check "its prompt waits for the app, dates filled in" bash -c "grep -q '^Check the build of 20[0-9][0-9]-' '$BCA_HOME/sources/pending/$AUTO_AGENT.txt'"
check "the conversation is tagged with the automation" grep -q '"automation": "morning-check"' "$BCA_HOME/automations/agents/$AUTO_AGENT.json"
check "a second run waits while the first one is going" bash -c "'$BIN' automation run morning-check | grep -q 'Skipped: the previous run is still going'"
check "bca automation history shows what each run did" bash -c "'$BIN' automation history morning-check > '$TMP/auto-history.txt' && grep -q 'Skipped: the previous run' '$TMP/auto-history.txt' && grep -q \"Started $AUTO_AGENT\" '$TMP/auto-history.txt'"
check "bca automation disable" bash -c "'$BIN' automation disable morning-check | grep -q 'is off' && '$BIN' automation list | grep -q '^morning-check  Morning check  \[off\]'"
check "bca automation add with a webhook trigger and a bca command" bash -c "'$BIN' automation add Ping --on webhook --command 'status --json' | grep -q '^Webhook: http://127.0.0.1:<port>/hook/'"
check "bca automation run of a command runs bca" bash -c "'$BIN' automation run ping | grep -q '^Command done'"
check "bca mcp add a second server on for every project" bash -c "'$BIN' mcp add extra --all -- /bin/sh -c true | grep -q 'Added extra'"
check "bca bot add" bash -c "'$BIN' bot add triage --project '$ADIR' --agent codex --instructions 'You sort new issues.' --prompt 'Sort what came in today.' --weekdays 08:30 --mcp tracker --allow status,tell | grep -q 'Added bot triage'"
check "the bot is a file of its own" grep -q '"name": "triage"' "$BCA_HOME/bots/triage.json"
check "bca bot list shows its schedule" bash -c "'$BIN' bot list | grep -A2 '^bot:triage' | grep -q 'Weekdays at 08:30'"
rm -f "$TMP/rec/codex.args"
"$BIN" bot run triage > "$TMP/bot-run.txt" 2>&1
BOT_AGENT="$(sed -n 's/^Started //p' "$TMP/bot-run.txt")"
check "bca bot run starts a conversation" test -n "$BOT_AGENT"
wait_for "the fake codex was launched" test -f "$TMP/rec/codex.args"
check "the bot run gets exactly its MCP servers" bash -c "grep -q '^mcp_servers.tracker=' '$TMP/rec/codex.args' && ! grep -q '^mcp_servers.extra=' '$TMP/rec/codex.args'"
check "its first message starts with its standing instructions" bash -c "head -1 '$BCA_HOME/sources/pending/$BOT_AGENT.txt' | grep -q 'You are the bot \"triage\"' && grep -q 'You sort new issues.' '$BCA_HOME/sources/pending/$BOT_AGENT.txt' && grep -q '\`bca status\`' '$BCA_HOME/sources/pending/$BOT_AGENT.txt'"
check "the conversation is tagged with the bot" grep -q '"bot": "triage"' "$BCA_HOME/automations/agents/$BOT_AGENT.json"
check "bca bot pause" bash -c "'$BIN' bot pause triage | grep -q 'paused' && grep -q '\"paused\": true' '$BCA_HOME/bots/triage.json'"
check "bca bot remove" bash -c "'$BIN' bot remove triage | grep -q 'Removed bot triage' && test ! -e '$BCA_HOME/bots/triage.json'"
echo "== Lead: bca lead start with a fake Lead, a shift handoff, an event wake-up, a refused merge into main"
# The fake claude now also plays the Lead: its first shift plans and spawns a worker and reports a context above the
# threshold (so BC Agents asks for a handoff and starts shift 2); the worker's /goal works as above; when the Lead is
# woken with "Worker one: done" it asks to merge into main and tries to merge without the approval.
LREPO="$TMP/leadrepo"
mkdir -p "$LREPO"
git -C "$LREPO" init -q -b main
echo hello > "$LREPO/README.md"
G "$LREPO" add . && G "$LREPO" commit -qm start
cat > "$TMP/bin/claude" <<SH
#!/bin/sh
hook() { printf '%s' "\$2" | '$BIN' hook claude "\$1"; }
hook SessionStart "{\"session_id\":\"s-\$BCA_ID\",\"source\":\"startup\"}"
t='$TMP'/"\$BCA_ID.jsonl"
while IFS= read -r line; do
  case "\$line" in
    "You are the Lead"*)
      n=\$(printf '%s' "\$line" | sed -n 's/.*This is shift \([0-9]*\)\..*/\1/p')
      hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"
      tokens=100
      if [ "\$n" = 1 ]; then
        '$BIN' lead plan milestone m1 "Files" >> '$TMP/lead-tools.log' 2>&1
        '$BIN' lead plan item one --title "File one" --milestone m1 >> '$TMP/lead-tools.log' 2>&1
        '$BIN' lead spawn --item one --goal "create one.txt" --check "test -f one.txt" >> '$TMP/lead-tools.log' 2>&1
        tokens=5000
      fi
      echo "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":\$tokens}}}" >> "\$t"
      echo "shift \$n \$BCA_ID" >> '$TMP/lead-shifts.log'
      hook Stop "{\"session_id\":\"s-\$BCA_ID\",\"transcript_path\":\"\$t\"}"
      ;;
    "BC Agents is starting a fresh shift"*)
      hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"
      '$BIN' lead handoff "Shift notes: item one is with a worker." >> '$TMP/lead-tools.log' 2>&1
      hook Stop "{\"session_id\":\"s-\$BCA_ID\",\"transcript_path\":\"\$t\"}"
      ;;
    *"Worker one: done"*)
      hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"
      echo "woken \$BCA_ID" >> '$TMP/lead-woken.log'
      '$BIN' lead request merge --why "m1 is done" > '$TMP/lead-request.txt' 2>&1
      '$BIN' lead merge > '$TMP/lead-merge.txt' 2>&1; echo "exit \$?" >> '$TMP/lead-merge.txt'
      hook Stop "{\"session_id\":\"s-\$BCA_ID\",\"transcript_path\":\"\$t\"}"
      ;;
    "/goal create "*)
      file=\$(printf '%s' "\$line" | sed -n 's/^\/goal create \([a-z.]*\).*/\1/p')
      hook UserPromptSubmit "{\"session_id\":\"s-\$BCA_ID\"}"
      echo done > "\$file"
      echo '{"type":"attachment","attachment":{"type":"goal_status","met":false,"sentinel":true}}' >> "\$t"
      echo '{"type":"attachment","attachment":{"type":"goal_status","met":true,"reason":"exists"}}' >> "\$t"
      hook Stop "{\"session_id\":\"s-\$BCA_ID\",\"transcript_path\":\"\$t\"}"
      ;;
  esac
done
SH
chmod +x "$TMP/bin/claude"
LEAD_ID="$(cd "$LREPO" && "$BIN" lead start --context-tokens 1000 --max-workers 1 'Make file one')"
check "lead start prints the Lead's id" test -n "$LEAD_ID"
LDIR="$BCA_HOME/leads/$LEAD_ID"
check "the run folder has state, rules, plan, journal and handoff" bash -c "for f in state.json rules.json plan.md journal.md handoff.md; do test -f '$LDIR'/\$f || exit 1; done"
for _ in $(seq 1 300); do grep -q '^shift 2 ' "$TMP/lead-shifts.log" 2>/dev/null && grep -q '^woken ' "$TMP/lead-woken.log" 2>/dev/null && [ -s "$TMP/lead-merge.txt" ] && break; sleep 0.2; done
LBRANCH="$(python3 -c "import json;print(json.load(open('$LDIR/state.json')).get('run_branch',''))")"
check "the first shift planned and spawned a worker" bash -c "grep -q 'Worker one added to' '$TMP/lead-tools.log' && grep -q 'one — File one' '$LDIR/plan.md'"
check "near the context limit the Lead handed over" bash -c "grep -q 'Shift 1 hands over: its context reached 5000 tokens' '$LDIR/journal.md' && grep -q 'Shift notes: item one is with a worker.' '$LDIR/handoff.md'"
check "a fresh shift started after the handoff" grep -q '^shift 2 ' "$TMP/lead-shifts.log"
check "the worker's work reached the Lead's run branch" bash -c "case '$LBRANCH' in bca/lead/*) git -C '$LREPO' show '$LBRANCH:one.txt' >/dev/null;; *) false;; esac"
check "the finished worker woke the Lead" grep -q '^woken ' "$TMP/lead-woken.log"
check "the Lead's request waits for the user" grep -q 'Request a1 (merge bca/lead/.* into main) is waiting for the user' "$TMP/lead-request.txt"
check "merging into main without approval is refused" bash -c "grep -q 'waits for the user.s approval of request a1' '$TMP/lead-merge.txt' && grep -q 'exit 1' '$TMP/lead-merge.txt' && ! git -C '$LREPO' show main:one.txt >/dev/null 2>&1"
check "bca lead status shows the request" bash -c "'$BIN' lead status '$LEAD_ID' | grep -q 'a1  merge bca/lead/'"
check "after the user's approval the merge goes into main" bash -c "'$BIN' lead approve a1 --lead '$LEAD_ID' && '$BIN' lead merge --lead '$LEAD_ID' | grep -q 'into main' && git -C '$LREPO' show main:one.txt >/dev/null"
check "an approval counts once" bash -c "'$BIN' lead merge --lead '$LEAD_ID' 2>&1 | grep -q 'needs the user.s approval'"
"$BIN" lead stop "$LEAD_ID" >/dev/null 2>&1
check "bca lead stop stops it" bash -c "'$BIN' lead status | grep -q \"^$LEAD_ID	stopped\""

echo "== Isolated mode (Docker, a fake claude in the image)"
check "bca sandbox help lists its commands" bash -c "'$BIN' sandbox help | grep -q 'bca sandbox image build'"
check "bca sandbox status says how Docker is, with or without it" bash -c "'$BIN' sandbox status | grep -q '^Docker: '"
check "bca new --isolated is refused together with --here" bash -c "! '$BIN' new claude --isolated --here 2>/dev/null"
ISO_BASE="$("$BIN" sandbox status --json 2>/dev/null | python3 -c 'import json,sys;print(json.load(sys.stdin)["image"])' 2>/dev/null)"
if ! docker info >/dev/null 2>&1; then
  echo "skip - isolated mode: Docker is not running"
elif ! docker image inspect "$ISO_BASE" >/dev/null 2>&1; then
  echo "skip - isolated mode: $ISO_BASE is not built (bca sandbox image build)"
else
  ISO_IMAGE="bc-agents/agent-test:smoke-$$"
  ISO="$TMP/iso"
  mkdir -p "$ISO"
  git -C "$ISO" init -q -b main && echo hi > "$ISO/README" && git -C "$ISO" add README \
    && git -C "$ISO" -c user.name=T -c user.email=t@example.invalid commit -qm init
  ISO_VOLUME="bca-agent-home-$(python3 -c "import hashlib,sys;print(hashlib.sha256(sys.argv[1].encode()).hexdigest()[:12])" "$(cd "$ISO" && pwd -P)")"
  iso_cleanup() { docker rm -f bca-claude-iso >/dev/null 2>&1; docker volume rm -f "$ISO_VOLUME" >/dev/null 2>&1; docker rmi -f "$ISO_IMAGE" >/dev/null 2>&1; }
  if docker build -q --build-arg "BASE=$ISO_BASE" -t "$ISO_IMAGE" tests/fixtures/sandbox >/dev/null; then
    (cd "$ISO" && BCA_SANDBOX_IMAGE="$ISO_IMAGE" "$BIN" new claude --isolated --task Iso >/dev/null)
    ISO_CLONE="$TMP/iso-wt/iso-claude-iso"
    iso_status() { "$BIN" sandbox ingest >/dev/null; python3 -c "import json,sys;sys.exit(json.load(open('$BCA_HOME/agents/claude-iso.json'))['status']!='$1')" 2>/dev/null; }
    wait_for "the isolated agent's hook events reach its record through the spool" iso_status needs_reply
    check "it ran as uid 1000 without capabilities, no new privileges, a read-only root" bash -c "grep -q 'uid=1000' '$ISO_CLONE/.probe' && grep -q 'CapEff:	0000000000000000' '$ISO_CLONE/.probe' && grep -q 'NoNewPrivs:	1' '$ISO_CLONE/.probe' && grep -q 'rootfs=read-only' '$ISO_CLONE/.probe'"
    check "it saw only its clone, none of the host" bash -c "grep -q 'workspace=.git README' '$ISO_CLONE/.probe' && ! grep -q 'visible=' '$ISO_CLONE/.probe'"
    check "the host's git commands in the clone run none of the planted traps" bash -c "echo x >> '$ISO_CLONE/README' && '$BIN' git commit claude-iso -m host >/dev/null && '$BIN' git rebase claude-iso >/dev/null && ! ls '$TMP'/iso-wt/PWNED* >/dev/null 2>&1"
    check "its transcript is on the host" bash -c "ls '$BCA_HOME'/sandbox/claude-iso/claude-projects/-workspace/*.jsonl >/dev/null"
  else
    bad "the fake agent image builds"
  fi
  iso_cleanup
fi

if [ "$fail" = 0 ]; then echo "SMOKE PASS"; else echo "SMOKE FAIL"; fi
exit "$fail"
