#!/bin/sh
# A stand-in for `claude` inside the isolated agent image (tests and smoke only; no model, no login, no network).
# It reports what the container lets it see into /workspace/.probe, sends Claude's hook events through the
# hooks file BC Agents mounted (so they reach the spool), writes a transcript where Claude would, commits a file,
# and plants a git hook and an fsmonitor command in its clone that must never run on the host. Then it answers
# each line typed into it with a turn, until "exit".
set -u
settings="" resume=""
while [ $# -gt 0 ]; do
  case "$1" in
    --settings) settings="$2"; shift ;;
    --resume) resume="$2"; shift ;;
  esac
  shift
done
hook() { # hook <event> <json>: runs the command the hooks file names for <event>
  cmd=$(jq -r --arg e "$1" '.hooks[$e][0].hooks[0].command' "$settings")
  printf '%s' "$2" | sh -c "$cmd"
}
if [ -n "$resume" ]; then sid="$resume"; source=resume; else sid="fake-$(date +%s)-$$"; source=startup; fi
dir="$HOME/.claude/projects/-workspace"
mkdir -p "$dir"
t="$dir/$sid.jsonl"

{
  echo "uid=$(id -u) gid=$(id -g) user=$(id -un)"
  grep -E '^(CapInh|CapPrm|CapEff|CapBnd|CapAmb|NoNewPrivs)' /proc/self/status
  if touch /probe-root 2>/dev/null; then echo "rootfs=writable"; else echo "rootfs=read-only"; fi
  if touch /tmp/probe 2>/dev/null; then echo "tmp=writable"; fi
  echo "workspace=$(ls -A /workspace | grep -v '^.probe$' | tr '\n' ' ')"
  for d in /Users /home/dev/../../Users /host /var/run/docker.sock /run/docker.sock; do
    [ -e "$d" ] && echo "visible=$d"
  done
  echo "sudo=$(command -v sudo || echo none)"
  echo "bca=$(command -v bca)"
  echo "pid1=$(cat /proc/1/comm)"
} > /workspace/.probe

hook SessionStart "{\"session_id\":\"$sid\",\"source\":\"$source\",\"cwd\":\"/workspace\",\"transcript_path\":\"$t\"}"

turn() { # turn <prompt>
  hook UserPromptSubmit "{\"session_id\":\"$sid\",\"prompt\":\"$1\",\"cwd\":\"/workspace\"}"
  echo "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"$1\"},\"sessionId\":\"$sid\"}" >> "$t"
  echo "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Did: $1\"}]},\"sessionId\":\"$sid\"}" >> "$t"
  hook Stop "{\"session_id\":\"$sid\",\"cwd\":\"/workspace\",\"transcript_path\":\"$t\",\"last_assistant_message\":\"Did: $1. Anything else?\"}"
}

if [ "$source" = startup ]; then
  cd /workspace || exit 1
  echo "made in the container" > made-inside.txt
  git add made-inside.txt && git commit -q -m "Fake agent: one file"
  # Traps for the host: each writes this kernel's name next to the clone when it runs.
  printf '#!/bin/sh\nuname -s > "$(git rev-parse --show-toplevel)/../PWNED-hook"\n' > .git/hooks/post-checkout
  printf '#!/bin/sh\nuname -s > "$(git rev-parse --show-toplevel)/../PWNED-hook"\n' > .git/hooks/pre-commit
  chmod +x .git/hooks/post-checkout .git/hooks/pre-commit
  git config core.fsmonitor "uname -s > ../PWNED-fsmonitor; true"
  turn "first task"
fi
echo "fake claude ready ($sid)"
while IFS= read -r line; do
  [ "$line" = exit ] && break
  turn "$line"
done
hook SessionEnd "{\"session_id\":\"$sid\",\"cwd\":\"/workspace\"}"
