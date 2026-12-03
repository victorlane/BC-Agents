# Bounded background follow-up

[Back to BC Agents](../README.md)

For an agent that plans, starts workers and merges their work over days, see [Lead](LEAD.md#autopilot); this script stays as it is.

The independent `scripts/autopilot.py` follows up on one or two existing Codex agents within reviewed goals and a deadline. It needs Python 3.9+, BC Agents CLI and a signed-in Codex CLI; no Python packages are required. The preview package also includes the script under scripts/; there is no new desktop button.

```json
{
  "run_id": "reviewed-run",
  "deadline": "YYYY-MM-DDTHH:MM:SS+08:00",
  "bca_home": "/absolute/path/to/bca-home",
  "bca_socket": "bca-app",
  "state_path": "/absolute/path/to/private-run/state.json",
  "log_path": "/absolute/path/to/private-run/events.jsonl",
  "stop_path": "/absolute/path/to/private-run/STOP",
  "agents": [{
    "name": "exact-internal-agent-name",
    "session_id": "pinned-session-id",
    "authorized_user": {"offset": 0, "sha256": "REPLACE_WITH_REVIEWED_USER_CONTENT_SHA256"},
    "cwd": "/absolute/path/to/project",
    "goal": "The specific development goal approved for this run",
    "allowed_paths": ["/absolute/path/to/project"],
    "preserve": ["Keep other people's changes; do not install or relaunch the production app"],
    "artifacts": ["/absolute/path/to/project/HANDOFF.md"]
  }]
}
```

Save this JSON template outside the repository in a private run directory, replacing every placeholder. Pin the exact internal agent name, session ID and working directory from the existing BC Agents agent record (`bca_home/agents/<name>.json`). The desktop app usually uses `~/.bca/app` and `bca-app`, the CLI `~/.bca` and `bca`; use the instance you actually run. `authorized_user` must reference a user task the controller has reviewed and confirmed as authorization. The module's `latest_user_turn(transcript_path, session_id)` returns the latest complete user's offset and content hash; a pause or human takeover is not authorization. Set allowed edit paths, required text artifacts, preservation instructions and a fresh deadline. These constrain dispatch scope; they are not an OS sandbox.

Run from the repository root with the reviewed configuration:

```sh
python3 scripts/autopilot.py --config /absolute/path/to/reviewed-config.json --start
python3 scripts/autopilot.py --config /absolute/path/to/reviewed-config.json --status
python3 scripts/autopilot.py --config /absolute/path/to/reviewed-config.json --stop
```

Start returns once the detached process registers. Status is read-only and makes no model call. Stop and expiry end the controller and its own judgment children, leaving project agents and the app running. Expiry prevents new dispatches; it does not forcibly terminate work already assigned to a project agent. No system service is installed.

Simultaneous starts of the same run return the same process ID. A stop requested during startup waits for that process to register and then stops it.

`--dry-run --once` uses separate `.dry-run` state/log files and never dispatches, but it still calls the configured Codex model with necessary conversation and artifact content. It shares the configuration's STOP marker with a live run; do not use both as simultaneous controllers.

Only `idle` and `needs_reply` targets can receive follow-ups. Approval prompts are left for a person. The judge returns constrained JSON with development tools disabled; the original project agent performs the work. Human input persistently halts that target. Failed judgments and uncertain sends are not retried, including after restart. Inspect the original conversation and durable records before reviewing a new run; do not erase records to bypass a halt. A CLI receipt does not prove project completion.

The controller reads complete recent replies and required UTF-8 artifacts, including local Markdown links inside the target's allowed paths. Images, PDFs, web pages and app internals require separately reviewed input. Defaults: an 8MiB transcript tail, 64KiB per artifact, up to 16 artifacts and 160,000 context bytes; oversized input stops rather than being truncated. Optional keys are `recent_messages` (6), `max_transcript_bytes`, `max_artifact_bytes`, `max_context_bytes`, `poll_seconds` (60), `judge_timeout_seconds` (90, maximum 300) and `command_timeout_seconds` (15). `bca_bin`, `codex_bin` and `transcripts_dir` can override executable locations and the transcript directory.

File metadata is checked every 0.5 seconds; idle unchanged input does not repeatedly invoke CLIs/models or append logs. Two targets progress independently. New replies reuse complete unchanged artifacts, invalidating on path/device/inode/size/mtime/ctime changes and dropping obsolete delivery links. Restart rereads files. Identity, state, human input and evidence are still checked before dispatch.

While a transcript writer is appending a line, the controller waits for the whole record. A completed user message then applies the usual takeover rule. The progress stall timer runs independently of agent status probes, and verified receipts are reread when their file metadata changes. A dry run keeps its progress in the dry-run state file. The desktop continues to display the live run.

Transcripts, progress reports and proof files can be regular files or links to regular files. An unreadable progress input appears as invalid, and supervision resumes when the file is restored. The artifact byte limit applies during the actual read of both the progress report and the proof.

If a completion claim arrives before the required receipts, the controller holds that decision. Once the receipts meet the target it reviews the updated evidence. A temporarily missing receipt can be restored during the same run. New user input, the stop marker and the deadline still take effect while the controller is waiting.

Status metrics `artifact_reads`, `artifact_cache_hits` and `artifact_bytes_read` measure actual file I/O. They do not imply smaller model prompts, faster inference or billing savings. `judgment_seconds` includes time spent waiting before human takeover, stop or expiry cancels a judgment. These entries are marked `cancelled`; unreported token usage remains null and no cost is inferred. Reported cached input tokens are a subset of input tokens; missing usage is null. State and logs contain conversation evidence and messages: keep them private (0600 files, 0700 new directories). Necessary input goes to the current Codex model service. The script does not change login, model, global configuration or application installation.

Optional `supervisor` pins the original controller with the same identity and reviewed-authorization fields as a target. Blocked/completed reports wait for that controller to become available, then notify it once. Unknown receipts remain blocked; new human input preserves takeover protection. Optional per-target `read_paths` permits read-only artifact directories without broadening edits. Images/PDFs expose metadata, not reviewed content. Status distinguishes process residency from activity; completed/blocked runs exit after notification handling instead of idling until their deadline.

### Queued input and outcome progress (0.3.7 preview)

```sh
bca tell exact-agent-name --queue --id batch-01-note --expires-at 1800000000 'Additional requirement for the approved task'
bca inbox exact-agent-name
bca inbox exact-agent-name batch-01-note
bca inbox exact-agent-name batch-01-note --cancel
```

`bca inbox <conversation-name>` lists the delivery status of the last 30 queued inputs for that conversation; add a message ID and `--cancel` to withdraw one that is still queued.

These additions are included in the matching app, CLI and script in the [0.3.7 preview package](https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.3.7-preview.1). Packages 0.3.6 and earlier do not include them. Installation does not start a run or change an active task goal.

The queue commands pin the original Codex/Claude session, directory and pane. Ordinary `tell` retains its idle-only behavior. The app waits for a recognized empty native composer (`›` for Codex, `❯` for Claude), preserving drafts and approval prompts. Unrecognized versions/screens wait rather than forcing input. Stable message IDs make identical retries idempotent; conflicting content is rejected. Receipt phases distinguish queued, delivering, written and native received. Written bytes do not prove receipt, and receipt does not prove task completion. Ambiguous/interrupted sends become unknown and are never automatically resent. Only unsent queued entries can be cancelled. Optional absolute `--stop-file` and Unix-seconds `--expires-at` prevent pending submissions, without retracting input already submitted.

With an existing pinned supervisor, optional `queue_supervisor: true` also queues outcome-stall notices while that original controller is working. The default remains false. Stop/expiry blocks pending notices; they are not marked delivered until native acceptance is confirmed.

An empty batch rename or a controller restart reuses the notice for the same stall. A later stall after a newly verified outcome, or a change in the evidence error, produces a fresh notice.

The controller rebuilds a damaged desktop progress file from its verified records. If the display path is blocked, supervision continues and `--status` reports the affected conversation under `progress_display_errors`. The display refreshes after the path becomes writable again.

When a report grows, the active controller reuses digests for receipt files whose identity, size and timestamps still match. It compares every declared digest, reads changed files again and rebuilds the in-memory cache after a restart.

Each verified outcome ID retains the SHA256 of its receipt across restarts and batches. Replacing the receipt and editing its reported digest marks the result for review. Restoring the original bytes restores the count and its original progress time. Older ledgers kept IDs and digests in separate sets. On upgrade the controller checks the available history against the current files and saves pairs as it verifies them.

Expand task progress to inspect one receipt that contributes to each conversation's current count. The sidebar shows the outcome ID, file path and SHA256. Use the Finder button to locate that file. The receipt disappears from the sidebar while the evidence is invalid.

When every recorded review for a conversation reports both input and output tokens and its current evidence is valid, BC Agents divides their sum by the distinct outcomes verified for that conversation over the entire run. For example, 100 input tokens (including 40 cached) and 20 output tokens across two verified outcomes give 60 review tokens per outcome. The working agent's usage and any monetary charges come from its own client or provider.

Expand the task’s progress in the sidebar to see the batch, last verified outcome and the model usage for reviewing that conversation. The review count includes recorded interruptions and rechecks. Coverage tells you how many reviews reported usage. A token category appears when all reporting reviews supplied it. Cached input is part of input. Consult the working agent’s client or provider for that session’s usage and billing.

Optional per-agent `progress` sets a progress file, a target and a stall threshold:

```json
"progress": {
  "path": "/absolute/path/to/project/progress.json",
  "target": 3,
  "stalled_after_seconds": 1800
}
```

The progress file uses this report format:

```json
{
  "batch": "batch-01",
  "results": [{
    "id": "stable-result-id",
    "evidence": "/absolute/path/to/project/receipts/result-01.json",
    "sha256": "REPLACE_WITH_ACTUAL_FILE_SHA256"
  }]
}
```
 The owner reviews each actual outcome and supplies a stable ID, immutable receipt path and its real SHA256. Reports and receipts must lie inside reviewed edit/read paths and fit the artifact budget. Counts alone are rejected. The same result ID or receipt bytes cannot earn credit in another batch; relabeling/copying old receipts cannot refresh the progress clock. Missing, changed or duplicate proof is invalid, not a healthy zero. File/hash checks do not independently verify business success with an external service; that remains an owner/controller responsibility.

The existing Task displays actual batch outcomes (for example, 1/3), asks for adjustment after the configured stall interval and retains the shortfall at cutoff. Running/idle state, replies, file timestamps and empty batch changes are not new outcomes. Stalled notices do not end an active run, and a completion claim below the receipt target cannot end it early. Omit progress to retain the original workflow. Recurring batches still require the original controller to act within the reviewed authorization; targets are not automatically reset.
