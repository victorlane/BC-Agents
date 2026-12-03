#!/usr/bin/env python3
"""Run one daily-analysis scheduling check; launchd calls this again every five minutes.

Reports are the completion record. A successful `tell` only records delivery, so an
idle agent that produced no report can be retried, at most three times per date.
"""
import argparse
from datetime import date, datetime, time, timedelta
import fcntl
import json
from pathlib import Path
import subprocess
from zoneinfo import ZoneInfo

TZ = ZoneInfo("Asia/Taipei")
READY = {"idle", "needs_reply"}
RETRY_SECONDS = 30 * 60
MAX_ATTEMPTS = 3


def save_state(path, state):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(state, ensure_ascii=False, indent=2) + "\n")
    tmp.replace(path)


def notify(message):
    result = subprocess.run(
        ["/usr/bin/osascript", "-e", "on run argv",
         "-e", 'display notification (item 1 of argv) with title "Daily Analysis"',
         "-e", "end run", message], capture_output=True, text=True, timeout=15)
    if result.returncode:
        print(json.dumps({"action": "notification_failed", "error": result.stderr.strip()}, ensure_ascii=False), flush=True)


def run_once(args, now):
    state = json.loads(args.state.read_text()) if args.state.exists() else {"days": {}}
    days = state["days"]
    # Before 09:10 only catch up older reports; yesterday becomes due at 09:10.
    through = args.through or (now.date() - timedelta(days=1 if now.time() >= time(9, 10) else 2))
    due = []
    day = args.first_day
    while day <= through:
        key = day.isoformat()
        report = args.reports / f"{key}.md"
        if report.is_file() and report.stat().st_size > 0:
            days.setdefault(key, {})["outcome"] = "reported"
        else:
            due.append(key)
        day += timedelta(days=1)

    def finish(action, **details):
        event = {"at": now.isoformat(), "action": action, "missing": due, **details}
        if not args.dry_run:
            state["last_check"] = event
            save_state(args.state, state)
            # One notification per changed failure, not on every five-minute check.
            notice = f"{now.date()}:{action}:{details.get('reason', '')}"
            if action in {"waiting", "blocked"} and state.get("notice") != notice:
                state["notice"] = notice
                save_state(args.state, state)
                notify(f"Daily analysis not done: {details.get('reason', action)}. Pending dates: {', '.join(due)}")
        print(json.dumps(event, ensure_ascii=False), flush=True)
        return event

    if not due:
        return finish("up_to_date")
    result = subprocess.run([str(args.bca), "status", "--json"], capture_output=True, text=True, check=True, timeout=30)
    conversations = json.loads(result.stdout)
    mine = [c for c in conversations if c.get("task") == args.task and c.get("cwd") == str(args.role_dir)]
    if any(c["status"] == "running" for c in mine):
        return finish("busy", reason="the analysis conversation is still running; checking next time")
    ready = [c for c in mine if c["status"] in READY]
    if not ready:
        reason = "no Daily Analysis conversation ready to take instructions" if not mine else "conversation not ready or waiting for approval: " + ", ".join(f"{c['name']}={c['status']}" for c in mine)
        return finish("waiting", reason=reason)

    eligible = []
    for key in due:
        record = days.get(key, {})
        if record.get("outcome") in {"sending", "send_unknown"}:
            return finish("blocked", reason=f"the last send for {key} has an unknown result; check the conversation first to avoid sending twice")
        if record.get("attempts", 0) < MAX_ATTEMPTS:
            eligible.append(key)
    if not eligible:
        return finish("blocked", reason="every missing date was tried three times without a report; look at the analysis conversation")
    key = eligible[0]
    record = days.get(key, {})
    if now.timestamp() - record.get("last_attempt", 0) < RETRY_SECONDS:
        return finish("cooldown", day=key)
    selected = sorted(ready, key=lambda c: c["name"])[0]
    if args.dry_run:
        return finish("would_send", day=key, agent=selected["name"])

    record = {"attempts": record.get("attempts", 0) + 1, "last_attempt": now.timestamp(),
              "agent": selected["name"], "outcome": "sending"}
    days[key] = record
    save_state(args.state, state)
    prompt = f"Start the analysis for {key}. Follow the daily analysis brief in this folder for that day and save the report to {args.reports / (key + '.md')}. This is an automatic catch-up run: analyse only that date, and do not regenerate a report that is already complete."
    try:
        sent = subprocess.run([str(args.bca), "tell", selected["name"], "--from", "scheduler", prompt],
                              capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as error:
        record["outcome"] = "send_unknown"
        record["error"] = str(error)
        return finish("blocked", reason=f"send result for {key} is unknown; check the conversation first to avoid sending twice")
    if sent.returncode:
        record["outcome"] = "send_unknown"
        record["error"] = (sent.stderr or sent.stdout).strip()
        return finish("blocked", reason=f"send for {key} failed; check the conversation first. The reason is in the state file")
    record["outcome"] = "sent"
    return finish("sent", day=key, agent=selected["name"], attempt=record["attempts"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--first-day", type=date.fromisoformat, required=True)
    parser.add_argument("--task", default="Daily Analysis")
    parser.add_argument("--role-dir", type=Path, default=Path.home() / ".bca/app/daily")
    parser.add_argument("--bca", type=Path, default=Path.home() / ".cargo/bin/bca")
    parser.add_argument("--state", type=Path, default=Path.home() / ".bca/daily-analysis-state.json")
    parser.add_argument("--through", type=date.fromisoformat, help="One-off catch-up through this date, including before 09:10")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    now = datetime.now(TZ)
    if args.through and args.through >= now.date():
        parser.error("--through must be before today")
    if args.dry_run:
        run_once(args, now)
        return
    args.state.parent.mkdir(parents=True, exist_ok=True)
    args.reports.mkdir(parents=True, exist_ok=True)
    with args.state.with_suffix(".lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print(json.dumps({"at": now.isoformat(), "action": "already_checking"}), flush=True)
            return
        run_once(args, now)


if __name__ == "__main__":
    main()
