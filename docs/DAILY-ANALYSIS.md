# Scheduling the daily analysis

## In the app: the built-in automation

Daily Analysis is the first built-in automation, `daily-analysis` ([AUTOMATIONS.md](AUTOMATIONS.md)). Turn it on in
**Automations**, or on the Daily Analysis card of the **Bots** page (Schedule: On). While the app runs it sends
`Start analysis <yesterday>` daily at 09:10 (this computer's time zone) to the open Daily Analysis conversation, the
same request **Request Analysis** queues; it never starts or resumes that conversation, and a run fails with the
reason when the conversation is missing or cannot take a message (waiting for approval, starting, ended). A 09:10
missed while the app was closed runs once when it opens. **Edit Schedule** changes the time, adds triggers, sets
the permissions and the daily cap (4).

With a **reports folder** and a **first day** set, each run asks instead for the oldest day from the first day through
yesterday whose `YYYY-MM-DD.md` is missing or empty in that folder, with the prompt the script below sends, at most
three times per day (counted from the run history); when every report is in, the run is recorded as skipped. The
first time the app makes this automation it takes the `--reports` and `--first-day` of a launchd job that runs
`daily-analysis.py` (from `~/Library/LaunchAgents`), and leaves the automation off: turn the launchd job off
(`launchctl unload <plist>`) before turning the automation on, or both will ask.

## With launchd: the script

Open **Daily analysis** in the sidebar once and select an agent. Complete its login and folder trust steps. The scheduler uses that existing conversation; it does not create or resume sessions or answer approval prompts.

`bca status` / `bca tell` recognize a fresh Codex instance waiting at its empty welcome composer, so it can receive its first instruction even before its first SessionStart event. Recognition covers only the observed English startup screen; any other screen stays "starting". The desktop sidebar keeps following the existing status hooks.

The scheduler is `scripts/daily-analysis.py` and needs only the Python standard library. The role's duties and data sources live in the daily-analysis directory (`~/.bca/app/daily`) in `CLAUDE.md` and `AGENTS.md`; edit them freely: BC Agents leaves an edited file alone, and deleting it restores the default at the next start. The project manager (`~/.bca/app/pm`) works the same way. The script only schedules the work.

```sh
python3 scripts/daily-analysis.py \
  --reports /absolute/path/to/daily-reports \
  --first-day 2026-11-14 --dry-run
```

- From 09:10 Asia/Taipei each day, the previous day is due; older gaps are eligible earlier.
- Starting at `--first-day`, it looks for missing `YYYY-MM-DD.md` files and sends one date at a time, oldest first. An empty file does not count as a report.
- While a conversation for the same directory and task is running, it waits for the next check instead of dispatching to another conversation.
- If the conversation is not ready, needs confirmation or does not exist, it records the reason and waits; it never creates or resumes a session itself.
- A successful send only counts as delivered. If the conversation stops without a report, it retries at least 30 minutes apart, up to three deliveries per date. A failed date does not block later dates forever.
- When a delivery result is uncertain it pauses: inspect the original conversation and `~/.bca/daily-analysis-state.json` first; do not simply resend.

Run it from launchd every 5 minutes: keep a `StartCalendarInterval` trigger at 09:10 and add `StartInterval=300` and `RunAtLoad=true`. `ProgramArguments` should use absolute paths for Python, the script and the reports directory, and pass both `--reports` and `--first-day`. Confirm with `--dry-run` under the same launchd environment that it can read the reports directory; macOS Desktop/Documents permissions may differ from an interactive terminal. Logs can go to `~/.bca/daily-analysis-kick.log`. Do not put `--through` in the recurring schedule.

For a one-off catch-up through a past date, add `--through YYYY-MM-DD`; today and future dates are refused. `--dry-run` only reads state: it sends no message and writes no state or notification. Nonempty dated report files record that an artifact was produced, not that its contents were reviewed or accepted. The state file stores no report content.
