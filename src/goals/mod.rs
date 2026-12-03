//! Goals: the user describes one goal; a planning conversation splits it into sub-goals (`plan.json`); each runs in
//! a fresh conversation on a worktree of its own with Claude Code's `/goal <condition>` (a plain prompt and BC
//! Agents' check command for other agents); finished ones are checked, merged into the goal's run branch and their
//! dependents started; at the end the run branch can go to a pull request. docs/GOALS.md has the whole flow.
//!
//! [`engine`] is the pure state machine, [`driver`] carries its effects out, [`store`] keeps each run in
//! `<home>/goal-runs/<id>/` (state.json, plan.json, journal.md), [`cli`] is `bca goal`.

pub mod cli;
pub mod driver;
pub mod engine;
pub mod matcher;
pub mod plan;
pub mod store;

/// What the planning conversation is told: the goal, where to write the plan and its exact shape.
pub fn planner_brief(run: &engine::Run) -> String {
    let plan = std::path::Path::new(&run.folder).join("plan.json");
    let agent_note = if run.has_goal_command() {
        "Each sub-goal runs in a fresh Claude Code session with /goal <condition>; a small model judges the condition from the conversation alone, after each turn, and it can be fooled, so the check command is what really decides."
    } else {
        "Each sub-goal runs in a fresh session of an agent without /goal: BC Agents decides when it is done only by running its check command, so every sub-goal needs one."
    };
    format!(
        "You are planning a goal for BC Agents. Do not start the work yourself; only write the plan.\n\
\n\
Goal: {goal}\n\
Project: {project}\n\
\n\
Read the project as far as you need, then split the goal into small sub-goals that can each be finished by one agent in one session, in its own Git worktree branched from the run branch (which already has the sub-goals it depends on merged). Sub-goals without dependencies between them run side by side, so keep the files they touch apart. {agent_note}\n\
\n\
Write the plan as JSON to {plan} in exactly this shape:\n\
{{\"subgoals\": [{{\"id\": \"short-id\", \"title\": \"Short title\", \"condition\": \"What done looks like, checkable from the conversation\", \"check\": \"a shell command that exits 0 only when it is done\", \"paths\": [\"src/part\"], \"depends_on\": [\"other-id\"]}}], \"check\": \"optional command for the whole goal\"}}\n\
\n\
Rules: ids are lowercase letters, digits and dashes (at most 40); every depends_on names another id; no cycles; conditions under 3000 characters. Give every sub-goal a check command wherever at all possible (a test, a build, a grep for what must exist): a sub-goal without one is trusted to the evaluator alone. The check runs in the sub-goal's worktree root. If BC Agents finds a problem with the plan it will tell you here; fix it and write the file again.",
        goal = run.goal.trim(),
        project = run.project,
        plan = plan.display(),
    )
}
