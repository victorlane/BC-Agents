use super::*;

const T0: u64 = 1_800_000_000;
const READY: Seen = Seen { ready: true, exited: false, idle_for: 0 };
const BUSY: Seen = Seen { ready: false, exited: false, idle_for: 0 };
const GONE: Seen = Seen { ready: false, exited: true, idle_for: 0 };

fn lead(agent: &str, rules: Rules) -> Lead {
    Lead {
        id: "l-1".into(),
        title: "Ship it".into(),
        goal: "Ship the importer".into(),
        project: "/p".into(),
        folder: "/home/leads/l-1".into(),
        agent: agent.into(),
        machine: "local".into(),
        source: None,
        state: LeadState::Running,
        pause: None,
        stop_reason: None,
        created_at: T0,
        goal_run: Some("g-1".into()),
        run_branch: None,
        base: None,
        shift: None,
        shifts: 0,
        restart_at: None,
        queue: Vec::new(),
        outbox: Vec::new(),
        approvals: Vec::new(),
        plan: Plan::default(),
        workers: Vec::new(),
        day: day_of(T0),
        turns_today: 0,
        extra_turns: 0,
        accounts_tried: Vec::new(),
        account: None,
        turns: 0,
        next_wake: None,
        prs: Vec::new(),
        ci_polled: 0,
        seen_items: Vec::new(),
        source_seeded: false,
        source_polled: 0,
        error: None,
        rules,
    }
}

fn quiet() -> Rules {
    Rules { checkin_hours: 0, ..Rules::default() }
}

fn world(now: u64, conversation: Option<Seen>) -> World {
    World { now, conversation, ..Default::default() }
}

/// Delivers every message the Lead has waiting, as a ready conversation takes them; returns their texts.
fn drain(l: &mut Lead, now: u64) -> Vec<String> {
    let mut sent = Vec::new();
    for _ in 0..10 {
        let effects = next(l, &world(now, Some(READY)));
        let Some((agent, text)) = effects.iter().find_map(|e| if let Effect::Deliver { agent, text } = e { Some((agent.clone(), text.clone())) } else { None }) else {
            if l.outbox.is_empty() {
                break;
            }
            continue;
        };
        apply(l, Event::Delivered { agent, text: text.clone() }, now).unwrap();
        sent.push(text);
    }
    sent
}

/// A Lead whose first shift runs in `agent` with its brief and /goal delivered.
fn working(agent_cmd: &str, rules: Rules) -> Lead {
    let mut l = lead(agent_cmd, rules);
    assert_eq!(next(&mut l, &world(T0, None)), vec![Effect::StartShift], "the first shift starts at once");
    assert!(next(&mut l, &world(T0, None)).is_empty(), "claimed once");
    apply(&mut l, Event::ShiftStarted { agent: "claude-lead-1".into() }, T0).unwrap();
    let sent = drain(&mut l, T0);
    assert!(sent[0].contains("You are the Lead"), "{}", sent[0]);
    assert!(sent[0].contains("/home/leads/l-1"));
    if agent_cmd == "claude" {
        assert_eq!(sent.len(), 2);
        assert!(sent[1].starts_with("/goal ") && sent[1].contains("25 turns"), "{}", sent[1]);
    } else {
        assert_eq!(sent.len(), 1, "no /goal for Codex");
    }
    l
}

fn turn(l: &mut Lead, now: u64, tokens: Option<u64>) {
    apply(l, Event::TurnEnded { agent: "claude-lead-1".into(), context_tokens: tokens }, now).unwrap();
}

fn ends(effects: &[Effect]) -> Vec<String> {
    effects.iter().filter_map(|e| if let Effect::End { agent } = e { Some(agent.clone()) } else { None }).collect()
}

#[test]
fn a_shift_hands_over_near_the_context_limit_and_a_fresh_one_starts() {
    let mut l = working("claude", quiet());
    turn(&mut l, T0 + 60, Some(100_000));
    assert!(next(&mut l, &world(T0 + 61, Some(READY))).is_empty(), "below the limit: nothing to do");
    turn(&mut l, T0 + 120, Some(151_000));
    next(&mut l, &world(T0 + 121, Some(BUSY)));
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::HandingOff);
    let sent = drain(&mut l, T0 + 122);
    assert_eq!(sent[0], "/goal clear");
    assert!(sent[1].contains("handoff.md") && sent[1].contains("151000 tokens"), "{}", sent[1]);
    // It writes handoff.md, then its turn ends: the shift ends and the next one starts.
    let mut w = world(T0 + 200, Some(READY));
    w.handoff_mtime = Some(T0 + 150);
    let effects = next(&mut l, &w);
    assert_eq!(ends(&effects), vec!["claude-lead-1"]);
    assert!(effects.contains(&Effect::StartShift));
    assert_eq!(l.shift.as_ref().map(|s| (s.n, s.phase)), Some((2, Phase::Starting)));
    assert_eq!(l.shifts, 2);
    apply(&mut l, Event::ShiftStarted { agent: "claude-lead-2".into() }, T0 + 210).unwrap();
    assert!(l.outbox[0].text.contains("This is shift 2"));
}

#[test]
fn without_a_known_context_the_turn_count_and_the_clock_hand_over() {
    let mut l = working("codex", Rules { shift_turns: 3, shift_hours: 0, ..quiet() });
    for t in 1..=2 {
        turn(&mut l, T0 + t, None);
    }
    next(&mut l, &world(T0 + 5, Some(READY)));
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::Working);
    turn(&mut l, T0 + 6, None);
    next(&mut l, &world(T0 + 7, Some(BUSY)));
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::HandingOff);
    assert!(!l.outbox.iter().any(|o| o.text == "/goal clear"), "Codex has no /goal");

    let mut l = working("claude", Rules { shift_hours: 8, ..quiet() });
    next(&mut l, &world(T0 + 8 * 3600 - 1, Some(READY)));
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::Working);
    next(&mut l, &world(T0 + 8 * 3600, Some(BUSY)));
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::HandingOff);
    // No handoff written: after HANDOFF_SECS the shift ends anyway and the next starts.
    let effects = next(&mut l, &world(T0 + 8 * 3600 + HANDOFF_SECS + 1, Some(BUSY)));
    assert_eq!(ends(&effects), vec!["claude-lead-1"]);
    assert!(effects.contains(&Effect::StartShift));
    assert_eq!(l.shift.as_ref().unwrap().n, 2);
}

#[test]
fn events_wake_the_lead_only_when_it_can_take_input() {
    let mut l = working("claude", quiet());
    l.plan.items.push(WorkItem { id: "parse".into(), title: "Parse".into(), milestone: None, status: ItemStatus::Todo, owner: None, branch: None, note: None });
    let worker = |state: &str| Worker { item: "parse".into(), state: state.into(), agent: Some("claude-w".into()), branch: Some("bca/ship-it/parse".into()), ..Default::default() };
    let mut w = world(T0 + 10, Some(BUSY));
    w.workers = Some(vec![worker("working")]);
    assert!(next(&mut l, &w).is_empty());
    assert_eq!((l.plan.items[0].status, l.plan.items[0].owner.as_deref()), (ItemStatus::Working, Some("claude-w")));
    assert!(l.queue.is_empty(), "starting work wakes nobody");
    w.now = T0 + 20;
    w.workers = Some(vec![worker("done")]);
    assert!(next(&mut l, &w).is_empty(), "the Lead is busy: the event waits");
    assert_eq!(l.queue.len(), 1);
    assert_eq!(l.plan.items[0].status, ItemStatus::Done);
    next(&mut l, &w);
    assert_eq!(l.queue.len(), 1, "seen once");
    apply(&mut l, Event::User(Action::Tell { text: "Also add docs".into() }), T0 + 21).unwrap();
    let sent = drain(&mut l, T0 + 30);
    assert!(sent[0].starts_with("BC Agents woke you:"), "{}", sent[0]);
    assert!(sent[0].contains("Worker parse: done") && sent[0].contains("The user says: Also add docs"), "{}", sent[0]);
    assert!(sent[1].starts_with("/goal "), "the goal is set again");
    assert!(l.queue.is_empty());
}

#[test]
fn an_ended_shift_restarts_on_the_next_event_after_a_crash() {
    let mut l = working("claude", quiet());
    let effects = next(&mut l, &world(T0 + 3600, Some(GONE)));
    assert_eq!(ends(&effects), vec!["claude-lead-1"], "its conversation ended (a crash)");
    assert_eq!(l.shift.as_ref().unwrap().phase, Phase::Ended);
    assert!(next(&mut l, &world(T0 + 3601, None)).is_empty(), "nothing to do: no new shift");
    // The state survives a restart of BC Agents (state.json round trip; rules come from rules.json).
    let text = serde_json::to_string(&l).unwrap();
    let mut back: Lead = serde_json::from_str(&text).unwrap();
    back.rules = l.rules.clone();
    assert_eq!(back, l);
    apply(&mut back, Event::User(Action::Tell { text: "status?".into() }), T0 + 4000).unwrap();
    assert_eq!(next(&mut back, &world(T0 + 4001, None)), vec![Effect::StartShift]);
    apply(&mut back, Event::ShiftStarted { agent: "claude-lead-2".into() }, T0 + 4002).unwrap();
    assert!(back.outbox[0].text.contains("What happened since the last shift:\n- The user says: status?"), "{}", back.outbox[0].text);
}

#[test]
fn a_shift_that_fails_to_start_or_dies_at_once_waits_before_the_next() {
    let mut l = lead("claude", quiet());
    next(&mut l, &world(T0, None));
    apply(&mut l, Event::ShiftFailed { error: "no tmux".into() }, T0).unwrap();
    assert!(l.error.as_deref().unwrap().contains("no tmux"));
    apply(&mut l, Event::User(Action::Tell { text: "hi".into() }), T0 + 1).unwrap();
    assert!(next(&mut l, &world(T0 + 10, None)).is_empty(), "backing off");
    assert_eq!(next(&mut l, &world(T0 + RESTART_SECS, None)), vec![Effect::StartShift]);
    // A claimed start never reported back is given up.
    let effects = next(&mut l, &world(T0 + RESTART_SECS + JOB_SECS + 1, None));
    assert!(effects.iter().any(|e| matches!(e, Effect::Journal(j) if j.contains("did not start in time"))));
    // A conversation that ended within SHORT_SHIFT also backs off.
    let mut l = working("claude", quiet());
    apply(&mut l, Event::User(Action::Tell { text: "go".into() }), T0 + 1).unwrap();
    next(&mut l, &world(T0 + 30, Some(GONE)));
    assert!(next(&mut l, &world(T0 + 31, None)).is_empty());
    assert_eq!(next(&mut l, &world(T0 + 30 + RESTART_SECS, None)), vec![Effect::StartShift]);
}

#[test]
fn the_daily_budget_pauses_asks_the_user_and_waits_for_the_next_day() {
    let mut l = working("claude", Rules { daily_turns: 10, ..quiet() });
    for t in 0..4 {
        turn(&mut l, T0 + t, None);
    }
    let mut w = world(T0 + 10, Some(READY));
    w.worker_turns_today = 5;
    assert!(!next(&mut l, &w).contains(&Effect::PauseWorkers), "9 of 10");
    w.worker_turns_today = 6;
    let effects = next(&mut l, &w);
    assert!(effects.contains(&Effect::PauseWorkers));
    assert_eq!((l.state, l.pause), (LeadState::Paused, Some(PauseReason::Budget)));
    assert!(l.outbox.iter().any(|o| o.text == "/goal clear"));
    let ask = l.pending().next().unwrap().clone();
    assert_eq!(ask.ask, Ask::Budget { turns: 10 });
    assert!(next(&mut l, &w).iter().all(|e| !matches!(e, Effect::PauseWorkers)), "asked once");
    assert_eq!(l.pending().count(), 1);
    // The next UTC day: fresh budget, the Lead goes on (and hears it was resumed).
    let tomorrow = (day_of(T0) + 1) * 86_400 + 5;
    let mut w = world(tomorrow, Some(BUSY));
    w.worker_turns_today = 0;
    let effects = next(&mut l, &w);
    assert!(effects.contains(&Effect::ResumeWorkers));
    assert_eq!((l.state, l.turns_today), (LeadState::Running, 0));
    assert_eq!(l.approvals[0].decision, Decision::Expired, "the request for more is moot");
    assert!(matches!(l.queue.last().map(|q| &q.wake), Some(Wake::Resumed)));
}

#[test]
fn approving_more_budget_resumes_at_once_and_accounts_are_tried_first() {
    let mut l = working("claude", Rules { daily_turns: 10, accounts: vec!["second".into()], ..quiet() });
    let mut w = world(T0 + 10, Some(BUSY));
    w.worker_turns_today = 10;
    assert_eq!(next(&mut l, &w), vec![Effect::SwitchAccount { account: "second".into() }], "the hook is tried first");
    apply(&mut l, Event::AccountSwitched { account: "second".into(), result: Err("not built yet".into()) }, T0 + 11).unwrap();
    assert!(next(&mut l, &w).contains(&Effect::PauseWorkers), "every account tried: wait");
    apply(&mut l, Event::User(Action::Approve { id: "a1".into() }), T0 + 12).unwrap();
    assert_eq!((l.state, l.extra_turns), (LeadState::Running, 10));
    assert!(!next(&mut l, &w).contains(&Effect::PauseWorkers), "10 more turns allowed");
    w.worker_turns_today = 20;
    assert!(next(&mut l, &w).contains(&Effect::PauseWorkers));
    assert_eq!(l.pending().count(), 1, "a new request for more");
    // Resume past the budget is the same as approving it.
    apply(&mut l, Event::User(Action::Resume), T0 + 13).unwrap();
    assert_eq!((l.state, l.extra_turns, l.pending().count()), (LeadState::Running, 20, 0));
    // A switched account brings a day's budget.
    let mut l = working("claude", Rules { daily_turns: 10, accounts: vec!["second".into()], ..quiet() });
    apply(&mut l, Event::AccountSwitched { account: "second".into(), result: Ok(()) }, T0).unwrap();
    assert_eq!((l.account.as_deref(), l.extra_turns), (Some("second"), 10));
}

#[test]
fn merging_into_main_and_closing_tasks_need_an_approval_that_counts_once() {
    let mut l = working("claude", quiet());
    assert!(l.merge_approval("main").unwrap_err().contains("bca lead request merge"));
    let ask = Ask::MergeMain { branch: "bca/lead/ship-it".into(), into: "main".into() };
    apply(&mut l, Event::User(Action::Request { ask: ask.clone(), why: "done".into() }), T0).unwrap();
    apply(&mut l, Event::User(Action::Request { ask, why: "again".into() }), T0).unwrap();
    assert_eq!(l.approvals.len(), 1, "the same request once");
    assert!(l.merge_approval("main").unwrap_err().contains("waits for the user's approval of request a1"));
    assert!(l.merge_approval("develop").is_err(), "an approval is for one branch");
    apply(&mut l, Event::User(Action::Deny { id: "a1".into() }), T0 + 1).unwrap();
    assert!(l.merge_approval("main").is_err());
    assert!(apply(&mut l, Event::User(Action::Approve { id: "a1".into() }), T0 + 2).unwrap_err().contains("No pending request a1"));
    assert!(matches!(&l.queue.last().unwrap().wake, Wake::Approval { approved: false, .. }));
    let close = Ask::CloseTask { source: "work".into(), item: "t1".into() };
    apply(&mut l, Event::User(Action::Request { ask: close, why: String::new() }), T0 + 3).unwrap();
    assert!(l.close_approval("a2").unwrap_err().contains("waits for the user's answer"));
    apply(&mut l, Event::User(Action::Approve { id: "a2".into() }), T0 + 4).unwrap();
    assert_eq!(l.close_approval("a2").unwrap(), ("work".into(), "t1".into()));
    apply(&mut l, Event::User(Action::UseApproval { id: "a2".into() }), T0 + 5).unwrap();
    assert!(l.close_approval("a2").unwrap_err().contains("used already"));
    assert!(apply(&mut l, Event::User(Action::UseApproval { id: "a1".into() }), T0 + 6).is_err(), "a denied one cannot be used");
}

#[test]
fn the_deadline_and_the_stop_file_stop_the_lead_and_its_workers() {
    let mut l = working("claude", Rules { deadline: Some(T0 + 100), ..quiet() });
    assert!(next(&mut l, &world(T0 + 99, Some(READY))).is_empty());
    let effects = next(&mut l, &world(T0 + 100, Some(READY)));
    assert_eq!(ends(&effects), vec!["claude-lead-1"]);
    assert!(effects.contains(&Effect::StopWorkers));
    assert_eq!((l.state, l.stop_reason.as_deref()), (LeadState::Stopped, Some("the deadline passed")));
    assert!(next(&mut l, &world(T0 + 200, Some(READY))).is_empty(), "a stopped Lead does nothing");

    let mut l = working("claude", quiet());
    let mut w = world(T0 + 5, Some(READY));
    w.stop_file = true;
    assert!(next(&mut l, &w).contains(&Effect::StopWorkers));
    assert_eq!(l.state, LeadState::Stopped);
}

#[test]
fn stop_when_done_finishes_once_every_item_is_settled_and_nothing_waits() {
    let mut l = working("claude", Rules { stop_when_done: true, ..quiet() });
    assert!(!l.plan.all_done(), "an empty plan is not done");
    let item = |id: &str, status| WorkItem { id: id.into(), title: id.into(), milestone: None, status, owner: None, branch: None, note: None };
    l.plan.items = vec![item("a", ItemStatus::Done), item("b", ItemStatus::Working)];
    next(&mut l, &world(T0 + 1, Some(BUSY)));
    assert_eq!(l.state, LeadState::Running);
    l.plan.items[1].status = ItemStatus::Dropped;
    next(&mut l, &world(T0 + 2, Some(BUSY)));
    assert_eq!((l.state, l.stop_reason.as_deref()), (LeadState::Finished, Some("every work item is done")));
}

#[test]
fn pause_and_resume_by_the_user() {
    let mut l = working("claude", quiet());
    let mut effects = apply(&mut l, Event::User(Action::Pause), T0).unwrap();
    assert!(effects.contains(&Effect::PauseWorkers));
    apply(&mut l, Event::User(Action::Tell { text: "later".into() }), T0 + 1).unwrap();
    let sent = drain(&mut l, T0 + 2);
    assert_eq!(sent, vec!["/goal clear"], "only the pause goes out while paused");
    assert_eq!(l.queue.len(), 1);
    effects = apply(&mut l, Event::User(Action::Resume), T0 + 3).unwrap();
    assert!(effects.contains(&Effect::ResumeWorkers));
    assert!(drain(&mut l, T0 + 4)[0].contains("The user says: later"));
    assert!(apply(&mut l, Event::User(Action::Resume), T0 + 5).is_err());
}

#[test]
fn check_ins_ci_and_new_task_source_items_wake_the_lead() {
    let mut l = working("claude", Rules { checkin_hours: 2, ..quiet() });
    next(&mut l, &world(T0 + 1, Some(BUSY)));
    assert_eq!(l.next_wake, Some(T0 + 7200), "set when the Lead started");
    next(&mut l, &world(T0 + 7199, Some(BUSY)));
    assert!(l.queue.is_empty());
    next(&mut l, &world(T0 + 7201, Some(BUSY)));
    assert!(matches!(l.queue.last().map(|q| &q.wake), Some(Wake::CheckIn)));
    assert_eq!(l.next_wake, Some(T0 + 7201 + 7200));
    apply(&mut l, Event::User(Action::WakeAt { at: T0 + 8000 }), T0 + 7300).unwrap();
    assert_eq!(l.next_wake, Some(T0 + 8000), "the Lead can ask to be woken");

    let mut l = working("claude", quiet());
    apply(&mut l, Event::User(Action::WatchPr { url: "https://x/pr/1".into() }), T0).unwrap();
    assert_eq!(next(&mut l, &world(T0 + CI_EVERY, Some(BUSY))), vec![Effect::ReadCi { url: "https://x/pr/1".into() }]);
    assert!(next(&mut l, &world(T0 + CI_EVERY + 1, Some(BUSY))).is_empty(), "read every CI_EVERY");
    apply(&mut l, Event::CiRead { url: "https://x/pr/1".into(), state: Ok("pending".into()) }, T0).unwrap();
    assert!(l.queue.is_empty(), "the first reading only records it");
    apply(&mut l, Event::CiRead { url: "https://x/pr/1".into(), state: Ok("failing".into()) }, T0).unwrap();
    apply(&mut l, Event::CiRead { url: "https://x/pr/1".into(), state: Ok("failing".into()) }, T0).unwrap();
    assert_eq!(l.queue.len(), 1, "a change wakes once");
    apply(&mut l, Event::CiRead { url: "https://x/pr/1".into(), state: Ok("merged".into()) }, T0).unwrap();
    assert!(next(&mut l, &world(T0 + 3 * CI_EVERY, Some(BUSY))).iter().all(|e| !matches!(e, Effect::ReadCi { .. })), "a merged one is no longer read");

    let mut l = working("claude", quiet());
    l.source = Some(SourceRef { name: "work".into(), item: None, milestone: None });
    assert!(next(&mut l, &world(T0 + SOURCE_EVERY, Some(BUSY))).contains(&Effect::ReadSource));
    apply(&mut l, Event::SourceRead(Ok(vec![("t1".into(), "Old".into())])), T0).unwrap();
    assert!(l.queue.is_empty(), "the first reading is the baseline");
    apply(&mut l, Event::SourceRead(Ok(vec![("t1".into(), "Old".into()), ("t2".into(), "New one".into())])), T0).unwrap();
    assert_eq!(l.queue.iter().map(|q| q.wake.line()).collect::<Vec<_>>(), vec!["A new item in work: t2 New one"]);
}

#[test]
fn workers_that_block_or_wait_for_approval_wake_the_lead() {
    let mut l = working("claude", quiet());
    let mut w = world(T0, Some(BUSY));
    w.workers = Some(vec![Worker { item: "a".into(), state: "working".into(), agent: Some("claude-w".into()), needs_approval: true, ..Default::default() }]);
    next(&mut l, &w);
    assert!(l.queue[0].wake.line().contains("waits for an approval"));
    w.workers = Some(vec![Worker { item: "a".into(), state: "blocked".into(), failure: Some("check failed twice".into()), ..Default::default() }]);
    next(&mut l, &w);
    assert!(l.queue[1].wake.line().contains("blocked: check failed twice"));
}

#[test]
fn the_plan_takes_milestones_and_items_and_shows_progress() {
    let mut l = working("claude", quiet());
    let item = |id: &str, ms: Option<&str>, status: Option<ItemStatus>| Action::Item { id: id.into(), title: Some(format!("Do {id}")), milestone: ms.map(str::to_string), status, owner: None, branch: None, note: None };
    assert!(apply(&mut l, Event::User(item("a", Some("m1"), None)), T0).unwrap_err().contains("No milestone m1"));
    assert!(apply(&mut l, Event::User(Action::Milestone { id: "Bad Id".into(), title: "x".into() }), T0).is_err());
    apply(&mut l, Event::User(Action::Milestone { id: "m1".into(), title: "Importer".into() }), T0).unwrap();
    apply(&mut l, Event::User(Action::Milestone { id: "m2".into(), title: "Docs".into() }), T0).unwrap();
    apply(&mut l, Event::User(item("a", Some("m1"), Some(ItemStatus::Done))), T0).unwrap();
    apply(&mut l, Event::User(item("b", Some("m1"), None)), T0).unwrap();
    assert!(apply(&mut l, Event::User(Action::Item { id: "c".into(), title: None, milestone: None, status: None, owner: None, branch: None, note: None }), T0).unwrap_err().contains("needs --title"));
    assert_eq!(l.plan.progress(Some("m1")), (1, 2));
    assert_eq!(l.plan.current().map(|m| m.id.as_str()), Some("m1"));
    assert!(crate::lead::goal_text(&l).starts_with("/goal Milestone m1 (Importer) is done per plan.md"));
    apply(&mut l, Event::User(item("b", None, Some(ItemStatus::Dropped))), T0).unwrap();
    assert_eq!(l.plan.current().map(|m| m.id.as_str()), Some("m2"), "m1 is settled; m2 has no items yet");
    let md = l.plan.markdown("Ship it");
    assert!(md.contains("## m1 — Importer (2/2 done)\n\n- [x] a — Do a (status: done)\n- [x] b — Do b (status: dropped)"), "{md}");
    assert!(md.contains("## m2 — Docs (0/0 done)"));
}
