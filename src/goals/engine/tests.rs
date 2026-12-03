use super::*;
use crate::goals::plan::{Plan, PlanItem};

fn item(id: &str, deps: &[&str], check: Option<&str>) -> PlanItem {
    PlanItem {
        id: id.into(),
        title: format!("Do {id}"),
        condition: format!("{id} is done"),
        check: check.map(str::to_string),
        depends_on: deps.iter().map(|d| d.to_string()).collect(),
        ..Default::default()
    }
}

fn run(agent: &str, parallel: u32) -> Run {
    Run {
        id: "g-1".into(),
        title: "Ship it".into(),
        goal: "Ship the feature".into(),
        project: "/p".into(),
        folder: "/home/goal-runs/g-1".into(),
        agent: agent.into(),
        parallel,
        budget_turns: 0,
        review: true,
        state: RunState::Planning,
        pause: None,
        created_at: 1,
        planner: None,
        planner_job: None,
        plan_seen: 0,
        plan_error: None,
        check: None,
        final_check: None,
        final_job: None,
        run_branch: None,
        base: None,
        branch_job: None,
        subgoals: Vec::new(),
        outbox: Vec::new(),
        day: day_of(1000),
        turns_today: 0,
        pr: None,
        error: None,
        resumed: Default::default(),
        plain: false,
        lead: None,
    }
}

fn world(now: u64, agents: &[(&str, Seen)]) -> World {
    World { now, agents: agents.iter().map(|(n, s)| (n.to_string(), *s)).collect(), plan_mtime: None }
}

const READY: Seen = Seen { ready: true, exited: false, idle_for: 0 };

/// A run past planning and review, on its run branch.
fn running(agent: &str, parallel: u32, items: Vec<PlanItem>) -> Run {
    let mut r = run(agent, parallel);
    apply(&mut r, Event::PlanRead(Ok(Plan { subgoals: items, check: None })), 1000).unwrap();
    assert_eq!(r.state, RunState::Review);
    apply(&mut r, Event::User(Action::Run), 1000).unwrap();
    assert_eq!(next(&mut r, &world(1000, &[])), vec![Effect::CreateRunBranch]);
    apply(&mut r, Event::RunBranch(Ok(("bca/goal/ship-it".into(), "main".into()))), 1000).unwrap();
    r
}

fn starts(effects: &[Effect]) -> Vec<String> {
    effects.iter().filter_map(|e| if let Effect::Start { id } = e { Some(id.clone()) } else { None }).collect()
}

fn state(r: &Run, id: &str) -> SubState {
    r.subgoals.iter().find(|s| s.item.id == id).unwrap().state
}

fn start(r: &mut Run, id: &str, agent: &str) {
    apply(r, Event::Started { id: id.into(), agent: agent.into(), branch: Some(format!("bca/ship-it/{id}")), worktree: Some(format!("/wt/{id}")) }, 1000).unwrap();
}

#[test]
fn planning_starts_a_planner_and_briefs_it_once() {
    let mut r = run("claude", 2);
    assert_eq!(next(&mut r, &world(1000, &[])), vec![Effect::StartPlanner]);
    assert!(next(&mut r, &world(1001, &[])).is_empty(), "claimed once");
    apply(&mut r, Event::PlannerStarted("claude-p".into()), 1001).unwrap();
    assert_eq!(r.outbox.len(), 1);
    assert!(r.outbox[0].text.contains("/home/goal-runs/g-1/plan.json"));
    assert!(next(&mut r, &world(1002, &[])).is_empty(), "not delivered before the planner can take input");
    let effects = next(&mut r, &world(1003, &[("claude-p", READY)]));
    assert!(matches!(&effects[..], [Effect::Deliver { agent, .. }] if agent == "claude-p"));
    let Effect::Deliver { agent, text } = effects[0].clone() else { unreachable!() };
    apply(&mut r, Event::Delivered { agent, text }, 1004).unwrap();
    assert!(r.outbox.is_empty());
}

#[test]
fn a_bad_plan_goes_back_to_the_planner() {
    let mut r = run("claude", 2);
    r.planner = Some("claude-p".into());
    apply(&mut r, Event::PlanRead(Err("Sub-goal b depends on x, which is not in the plan.".into())), 1000).unwrap();
    assert_eq!(r.state, RunState::Planning);
    assert!(r.outbox[0].text.contains("depends on x"));
    let mut w = world(1000, &[]);
    w.plan_mtime = Some(5);
    assert_eq!(next(&mut r, &w), vec![Effect::ReadPlan], "a rewritten plan.json is read again");
    assert!(next(&mut r, &w).is_empty());
}

#[test]
fn no_review_runs_the_plan_at_once() {
    let mut r = run("claude", 2);
    r.review = false;
    apply(&mut r, Event::PlanRead(Ok(Plan { subgoals: vec![item("a", &[], None)], check: None })), 1000).unwrap();
    assert_eq!(r.state, RunState::Running);
}

#[test]
fn dependencies_and_the_parallel_limit_decide_what_starts() {
    let mut r = running("claude", 2, vec![item("a", &[], Some("true")), item("b", &[], None), item("c", &[], None), item("d", &["a"], None)]);
    let first = next(&mut r, &world(1000, &[]));
    assert_eq!(starts(&first), vec!["a", "b"], "two at once, in plan order");
    assert!(starts(&next(&mut r, &world(1001, &[]))).is_empty());
    start(&mut r, "a", "claude-a");
    start(&mut r, "b", "claude-b");
    assert!(r.outbox.iter().any(|o| o.agent == "claude-a" && o.text.starts_with("/goal a is done")));
    // a is met, checked, merged: d (which waits for a) and c may start.
    apply(&mut r, Event::TurnEnded { agent: "claude-a".into(), verdict: Some(Verdict::Achieved("ok".into())) }, 1002).unwrap();
    assert_eq!(state(&r, "a"), SubState::Checking);
    let effects = next(&mut r, &world(1002, &[]));
    assert!(effects.contains(&Effect::Check { id: "a".into(), command: "true".into() }));
    apply(&mut r, Event::Checked { id: "a".into(), ok: true, tail: String::new() }, 1003).unwrap();
    assert_eq!(next(&mut r, &world(1003, &[])), vec![Effect::Merge { id: "a".into() }]);
    let ended = apply(&mut r, Event::Merged { id: "a".into(), result: Ok("merged".into()) }, 1004).unwrap();
    assert!(ended.contains(&Effect::End { agent: "claude-a".into() }), "a done session is ended, resumable");
    assert_eq!(starts(&next(&mut r, &world(1004, &[]))), vec!["c"], "one slot: the first ready one in order");
}

#[test]
fn a_met_goal_without_a_check_goes_straight_to_merging() {
    let mut r = running("claude", 1, vec![item("a", &[], None)]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    apply(&mut r, Event::TurnEnded { agent: "claude-a".into(), verdict: Some(Verdict::Achieved(String::new())) }, 1001).unwrap();
    assert_eq!(next(&mut r, &world(1001, &[])), vec![Effect::Merge { id: "a".into() }]);
    apply(&mut r, Event::Merged { id: "a".into(), result: Ok("merged".into()) }, 1002).unwrap();
    next(&mut r, &world(1002, &[]));
    assert_eq!(r.state, RunState::Finished);
}

#[test]
fn a_failed_check_reissues_the_goal_once_then_a_fresh_session_then_blocked() {
    let mut r = running("claude", 1, vec![item("a", &[], Some("make test"))]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    r.outbox.clear();
    let met = || Event::TurnEnded { agent: "claude-a".into(), verdict: Some(Verdict::Achieved(String::new())) };
    apply(&mut r, met(), 1001).unwrap();
    next(&mut r, &world(1001, &[]));
    apply(&mut r, Event::Checked { id: "a".into(), ok: false, tail: "1 test failed".into() }, 1002).unwrap();
    assert_eq!(state(&r, "a"), SubState::Working, "told and given the goal again");
    assert_eq!(r.outbox.len(), 2);
    assert!(r.outbox[0].text.contains("1 test failed"));
    assert!(r.outbox[1].text.starts_with("/goal a is done"));
    r.outbox.clear();
    apply(&mut r, met(), 1003).unwrap();
    next(&mut r, &world(1003, &[]));
    let effects = apply(&mut r, Event::Checked { id: "a".into(), ok: false, tail: "still failing".into() }, 1004).unwrap();
    assert!(effects.contains(&Effect::End { agent: "claude-a".into() }));
    assert_eq!(state(&r, "a"), SubState::Waiting, "a fresh session tries once more");
    assert_eq!(starts(&next(&mut r, &world(1005, &[]))), vec!["a"]);
    start(&mut r, "a", "claude-a2");
    assert!(r.outbox[0].text.contains("An earlier attempt failed: The check failed: still failing"), "{}", r.outbox[0].text);
    apply(&mut r, Event::TurnEnded { agent: "claude-a2".into(), verdict: Some(Verdict::Failed("impossible".into())) }, 1006).unwrap();
    assert_eq!(state(&r, "a"), SubState::Blocked, "the second session failing blocks it");
    assert!(starts(&next(&mut r, &world(1007, &[]))).is_empty());
    assert_eq!(r.subgoals[0].sessions, vec!["claude-a", "claude-a2"]);
    // Retry starts a new round of two sessions; Skip lets dependents go on.
    apply(&mut r, Event::User(Action::Retry { id: "a".into() }), 1008).unwrap();
    assert_eq!(starts(&next(&mut r, &world(1008, &[]))), vec!["a"]);
}

#[test]
fn skipping_lets_dependents_start() {
    let mut r = running("claude", 2, vec![item("a", &[], None), item("b", &["a"], None)]);
    next(&mut r, &world(1000, &[]));
    apply(&mut r, Event::StartFailed { id: "a".into(), error: "boom".into() }, 1000).unwrap();
    next(&mut r, &world(1000, &[]));
    apply(&mut r, Event::StartFailed { id: "a".into(), error: "boom".into() }, 1000).unwrap();
    assert_eq!(state(&r, "a"), SubState::Blocked);
    apply(&mut r, Event::User(Action::Skip { id: "a".into() }), 1001).unwrap();
    assert_eq!(starts(&next(&mut r, &world(1001, &[]))), vec!["b"]);
}

#[test]
fn agents_without_goal_need_checks_and_get_continue_messages() {
    let mut r = running("codex", 2, vec![item("a", &[], Some("test -f a")), item("b", &[], None)]);
    assert!(r.cannot_run(&r.subgoals[1]).is_some());
    let effects = next(&mut r, &world(1000, &[]));
    assert_eq!(starts(&effects), vec!["a"]);
    assert_eq!(state(&r, "b"), SubState::Blocked);
    start(&mut r, "a", "codex-a");
    assert!(r.outbox[0].text.starts_with("a is done"), "a plain prompt, no /goal");
    r.outbox.clear();
    for n in 1..=NUDGES {
        apply(&mut r, Event::TurnEnded { agent: "codex-a".into(), verdict: None }, 1000).unwrap();
        assert_eq!(state(&r, "a"), SubState::Checking);
        next(&mut r, &world(1000, &[]));
        apply(&mut r, Event::Checked { id: "a".into(), ok: false, tail: "no a".into() }, 1000).unwrap();
        assert_eq!(r.subgoals[0].nudges, n);
        assert!(r.outbox.pop().unwrap().text.starts_with("continue: "));
    }
    apply(&mut r, Event::TurnEnded { agent: "codex-a".into(), verdict: None }, 1000).unwrap();
    next(&mut r, &world(1000, &[]));
    apply(&mut r, Event::Checked { id: "a".into(), ok: false, tail: "no a".into() }, 1000).unwrap();
    assert_eq!(state(&r, "a"), SubState::Waiting, "out of nudges: a fresh session");
}

#[test]
fn a_stalled_or_ended_session_fails() {
    let mut r = running("claude", 2, vec![item("a", &[], None), item("b", &[], None)]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    start(&mut r, "b", "claude-b");
    r.outbox.clear();
    let idle = Seen { ready: true, exited: false, idle_for: STALL_SECS };
    let gone = Seen { ready: false, exited: true, idle_for: 0 };
    next(&mut r, &world(2000, &[("claude-a", idle), ("claude-b", gone)]));
    assert_eq!(state(&r, "a"), SubState::Starting, "failed, then started again at once");
    assert_eq!(r.subgoals[0].failure.as_deref(), Some("The session stopped without reaching its goal."));
    assert_eq!(r.subgoals[1].failure.as_deref(), Some("The session ended before its goal was met."));
}

#[test]
fn the_daily_budget_pauses_and_the_next_day_resumes() {
    let mut r = running("claude", 1, vec![item("a", &[], None)]);
    r.budget_turns = 2;
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    r.outbox.clear();
    apply(&mut r, Event::TurnEnded { agent: "claude-a".into(), verdict: None }, 1000).unwrap();
    apply(&mut r, Event::TurnEnded { agent: "claude-a".into(), verdict: None }, 1000).unwrap();
    assert_eq!((r.state, r.pause), (RunState::Paused, Some(PauseReason::Budget)));
    assert_eq!(r.outbox.pop().unwrap().text, "/goal clear");
    assert!(next(&mut r, &world(1001, &[])).is_empty());
    next(&mut r, &world(1000 + 86_400, &[]));
    assert_eq!(r.state, RunState::Running);
    assert!(r.outbox[0].text.starts_with("/goal a is done"), "the goal is set again");
}

#[test]
fn pause_resume_and_stop() {
    let mut r = running("claude", 2, vec![item("a", &[], None), item("b", &[], None)]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    r.outbox.clear();
    apply(&mut r, Event::User(Action::Pause), 1001).unwrap();
    assert_eq!(r.outbox[0].text, "/goal clear");
    assert!(starts(&next(&mut r, &world(1001, &[]))).is_empty());
    apply(&mut r, Event::User(Action::Resume), 1002).unwrap();
    assert_eq!(r.state, RunState::Running);
    let effects = apply(&mut r, Event::User(Action::Stop), 1003).unwrap();
    assert!(effects.contains(&Effect::End { agent: "claude-a".into() }));
    assert!(r.outbox.is_empty());
    assert!(next(&mut r, &world(1004, &[("claude-a", READY)])).is_empty());
    assert!(apply(&mut r, Event::User(Action::Run), 1005).is_err());
}

#[test]
fn the_plan_can_be_edited_reordered_dropped_and_merged_before_it_runs() {
    let mut r = run("claude", 2);
    apply(&mut r, Event::PlanRead(Ok(Plan { subgoals: vec![item("a", &[], Some("x")), item("b", &[], Some("y")), item("c", &["b"], None)], check: None })), 1000).unwrap();
    apply(&mut r, Event::User(Action::Edit { id: "a".into(), title: "A".into(), condition: "new".into(), check: Some(" ".into()) }), 1000).unwrap();
    assert_eq!((r.subgoals[0].item.condition.as_str(), r.subgoals[0].item.check.as_ref()), ("new", None));
    apply(&mut r, Event::User(Action::Move { id: "c".into(), by: -1 }), 1000).unwrap();
    assert_eq!(r.subgoals.iter().map(|s| s.item.id.as_str()).collect::<Vec<_>>(), ["a", "c", "b"]);
    apply(&mut r, Event::User(Action::Merge { id: "a".into(), other: "b".into() }), 1000).unwrap();
    assert_eq!(r.subgoals.len(), 2);
    assert_eq!(r.subgoals[0].item.check.as_deref(), Some("y"));
    assert_eq!(r.subgoals[1].item.depends_on, vec!["a"], "who waited for b waits for a");
    let err = apply(&mut r, Event::User(Action::Edit { id: "zz".into(), title: "t".into(), condition: "c".into(), check: None }), 1000).unwrap_err();
    assert!(err.contains("No sub-goal zz"));
    apply(&mut r, Event::User(Action::Drop { id: "a".into() }), 1000).unwrap();
    assert!(r.subgoals[0].item.depends_on.is_empty());
}

#[test]
fn a_new_plan_keeps_started_work() {
    let mut r = running("claude", 1, vec![item("a", &[], None), item("b", &[], None)]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    let plan = Plan { subgoals: vec![item("a", &[], Some("changed")), item("b1", &["a"], None), item("b2", &["b1"], None)], check: Some("make".into()) };
    apply(&mut r, Event::PlanRead(Ok(plan)), 1001).unwrap();
    let ids: Vec<&str> = r.subgoals.iter().map(|s| s.item.id.as_str()).collect();
    assert_eq!(ids, ["a", "b1", "b2"]);
    assert_eq!(r.subgoals[0].item.check, None, "a started: kept as it was");
    assert_eq!(r.check.as_deref(), Some("make"));
    let cyclic = Plan { subgoals: vec![item("a", &[], None), item("x", &["y"], None), item("y", &["x"], None)], check: None };
    apply(&mut r, Event::PlanRead(Ok(cyclic)), 1002).unwrap();
    assert!(r.plan_error.as_deref().unwrap().contains("cycle"));
    assert_eq!(r.subgoals.len(), 3, "a bad plan changes nothing");
}

#[test]
fn a_final_check_runs_once_everything_is_done() {
    let mut r = running("claude", 1, vec![item("a", &[], None)]);
    r.check = Some("make all".into());
    r.subgoals[0].state = SubState::Done;
    assert_eq!(next(&mut r, &world(1000, &[])), vec![Effect::FinalCheck { command: "make all".into() }]);
    assert!(next(&mut r, &world(1001, &[])).is_empty());
    apply(&mut r, Event::FinalChecked { ok: true, tail: String::new() }, 1002).unwrap();
    assert_eq!(r.state, RunState::Finished);
}

#[test]
fn the_goal_text_stays_within_the_limit() {
    let mut r = running("claude", 1, vec![item("a", &[], None)]);
    r.subgoals[0].item.condition = "c".repeat(crate::goals::plan::MAX_CONDITION);
    r.subgoals[0].failure = Some("f".repeat(5000));
    r.goal = "g".repeat(5000);
    let text = r.goal_text(&r.subgoals[0]);
    assert!(text.chars().count() <= GOAL_LIMIT, "{}", text.chars().count());
    assert!(text.starts_with("/goal ccc"));
}

#[test]
fn state_round_trips_through_json() {
    let mut r = running("claude", 2, vec![item("a", &[], Some("true")), item("b", &["a"], None)]);
    next(&mut r, &world(1000, &[]));
    start(&mut r, "a", "claude-a");
    let text = serde_json::to_string_pretty(&r).unwrap();
    let back: Run = serde_json::from_str(&text).unwrap();
    assert_eq!(back, r);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["subgoals"][0]["id"], "a", "plan fields sit beside the progress fields");
    assert_eq!(value["subgoals"][0]["state"], "working");
}

#[test]
fn a_lead_run_takes_sub_goals_over_time_and_never_finishes_by_itself() {
    let mut r = running("claude", 1, vec![item("a", &[], Some("true"))]);
    r.lead = Some("l-1".into());
    assert_eq!(starts(&next(&mut r, &world(1000, &[]))), vec!["a"]);
    start(&mut r, "a", "claude-a");
    apply(&mut r, Event::TurnEnded { agent: "claude-a".into(), verdict: Some(Verdict::Achieved("ok".into())) }, 1001).unwrap();
    next(&mut r, &world(1002, &[]));
    apply(&mut r, Event::Checked { id: "a".into(), ok: true, tail: String::new() }, 1002).unwrap();
    next(&mut r, &world(1003, &[]));
    apply(&mut r, Event::Merged { id: "a".into(), result: Ok("merged".into()) }, 1003).unwrap();
    next(&mut r, &world(1004, &[]));
    assert_eq!(r.state, RunState::Running, "every sub-goal done, but a Lead's run stays open");
    let err = apply(&mut r, Event::User(Action::Add { item: item("b", &["zz"], None) }), 1005).unwrap_err();
    assert!(err.contains("not in the plan"), "{err}");
    assert!(apply(&mut r, Event::User(Action::Add { item: item("a", &[], None) }), 1005).unwrap_err().contains("used twice"));
    apply(&mut r, Event::User(Action::Add { item: item("b", &["a"], None) }), 1005).unwrap();
    assert_eq!(starts(&next(&mut r, &world(1006, &[]))), vec!["b"], "a dependency already done");
    apply(&mut r, Event::User(Action::Stop), 1007).unwrap();
    assert!(apply(&mut r, Event::User(Action::Add { item: item("c", &[], None) }), 1008).is_err());
}

#[test]
fn a_plain_folder_run_starts_without_a_run_branch() {
    let mut r = run("claude", 1);
    r.plain = true;
    apply(&mut r, Event::PlanRead(Ok(Plan { subgoals: vec![item("a", &[], None), item("b", &[], None)], check: None })), 1000).unwrap();
    apply(&mut r, Event::User(Action::Run), 1000).unwrap();
    let effects = next(&mut r, &world(1000, &[]));
    assert!(!effects.contains(&Effect::CreateRunBranch), "{effects:?}");
    assert_eq!(starts(&effects), ["a"], "one at a time in the shared folder");
    apply(&mut r, Event::Started { id: "a".into(), agent: "claude-a".into(), branch: None, worktree: None }, 1000).unwrap();
    assert_eq!(state(&r, "a"), SubState::Working);
}
