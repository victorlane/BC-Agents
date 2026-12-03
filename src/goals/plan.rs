//! The plan a goal's planning conversation writes to `<run folder>/plan.json`: sub-goals, each with a condition the
//! agent works toward, an optional check command BC Agents runs itself, the paths it touches and what it waits for.

use crate::agent::Res;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// `/goal <condition>` takes at most 4000 characters; the condition keeps room for the context BC Agents adds.
pub const MAX_CONDITION: usize = 3000;
/// Sub-goal ids become branch and folder names.
const MAX_ID: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub id: String,
    pub title: String,
    /// What done looks like, checkable from the conversation (Claude Code's goal evaluator reads only the transcript).
    pub condition: String,
    /// A shell command run in the sub-goal's worktree; exit status 0 means done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub subgoals: Vec<PlanItem>,
    /// Run on the run branch once every sub-goal is done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
}

/// Reads and validates plan.json's text.
pub fn parse(text: &str) -> Res<Plan> {
    let mut plan: Plan = serde_json::from_str(text).map_err(|e| format!("plan.json is not valid JSON for a plan: {e}"))?;
    for item in &mut plan.subgoals {
        item.check = item.check.take().map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    }
    plan.check = plan.check.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    validate(&plan.subgoals)?;
    Ok(plan)
}

fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Every id usable and unique, every condition present and short enough, every dependency known, and no cycles.
pub fn validate(items: &[PlanItem]) -> Res<()> {
    if items.is_empty() {
        return Err("The plan has no sub-goals.".into());
    }
    let mut seen = BTreeSet::new();
    for item in items {
        if !id_ok(&item.id) {
            return Err(format!("Sub-goal id {:?} must be 1-{MAX_ID} lowercase letters, digits or dashes.", item.id));
        }
        if !seen.insert(item.id.as_str()) {
            return Err(format!("Sub-goal id {} is used twice.", item.id));
        }
        if item.title.trim().is_empty() {
            return Err(format!("Sub-goal {} has no title.", item.id));
        }
        if item.condition.trim().is_empty() {
            return Err(format!("Sub-goal {} has no condition.", item.id));
        }
        if item.condition.chars().count() > MAX_CONDITION {
            return Err(format!("The condition of sub-goal {} is longer than {MAX_CONDITION} characters.", item.id));
        }
    }
    for item in items {
        for dep in &item.depends_on {
            if dep == &item.id {
                return Err(format!("Sub-goal {} depends on itself.", item.id));
            }
            if !seen.contains(dep.as_str()) {
                return Err(format!("Sub-goal {} depends on {dep}, which is not in the plan.", item.id));
            }
        }
    }
    match cycle(items) {
        Some(path) => Err(format!("The dependencies form a cycle: {}.", path.join(" -> "))),
        None => Ok(()),
    }
}

/// A dependency cycle as the ids along it (the first repeated at the end), if there is one.
fn cycle(items: &[PlanItem]) -> Option<Vec<String>> {
    let deps: BTreeMap<&str, &[String]> = items.iter().map(|i| (i.id.as_str(), i.depends_on.as_slice())).collect();
    // 0 unvisited, 1 on the current path, 2 finished.
    let mut mark: BTreeMap<&str, u8> = BTreeMap::new();
    fn visit<'a>(id: &'a str, deps: &BTreeMap<&'a str, &'a [String]>, mark: &mut BTreeMap<&'a str, u8>, path: &mut Vec<&'a str>) -> Option<Vec<String>> {
        match mark.get(id) {
            Some(2) => return None,
            Some(1) => {
                let start = path.iter().position(|p| *p == id).unwrap_or(0);
                let mut found: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
                found.push(id.to_string());
                return Some(found);
            }
            _ => {}
        }
        mark.insert(id, 1);
        path.push(id);
        for dep in deps.get(id).copied().unwrap_or_default() {
            if let Some(found) = visit(dep, deps, mark, path) {
                return Some(found);
            }
        }
        path.pop();
        mark.insert(id, 2);
        None
    }
    let mut path = Vec::new();
    items.iter().find_map(|i| visit(&i.id, &deps, &mut mark, &mut path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, deps: &[&str]) -> PlanItem {
        PlanItem { id: id.into(), title: id.into(), condition: format!("{id} is done"), depends_on: deps.iter().map(|d| d.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn a_good_plan_parses() {
        let text = r#"{"subgoals":[{"id":"api","title":"API","condition":"tests pass","check":"  cargo test  ","paths":["src/api"]},
            {"id":"ui","title":"UI","condition":"page shows","depends_on":["api"],"check":""}],"check":"make all"}"#;
        let plan = parse(text).unwrap();
        assert_eq!(plan.subgoals.len(), 2);
        assert_eq!(plan.subgoals[0].check.as_deref(), Some("cargo test"));
        assert_eq!(plan.subgoals[1].check, None, "an empty check is no check");
        assert_eq!(plan.check.as_deref(), Some("make all"));
    }

    #[test]
    fn unknown_and_self_dependencies_are_named() {
        let err = validate(&[item("a", &["x"])]).unwrap_err();
        assert!(err.contains("a depends on x, which is not in the plan"), "{err}");
        let err = validate(&[item("a", &["a"])]).unwrap_err();
        assert!(err.contains("depends on itself"), "{err}");
    }

    #[test]
    fn cycles_are_shown_along_their_path() {
        let err = validate(&[item("a", &["b"]), item("b", &["c"]), item("c", &["a"]), item("d", &[])]).unwrap_err();
        assert!(err.contains("a -> b -> c -> a"), "{err}");
        assert!(validate(&[item("a", &[]), item("b", &["a"]), item("c", &["a", "b"])]).is_ok(), "a diamond is no cycle");
    }

    #[test]
    fn ids_titles_and_conditions_are_checked() {
        assert!(validate(&[]).unwrap_err().contains("no sub-goals"));
        assert!(validate(&[item("Bad Id", &[])]).unwrap_err().contains("lowercase"));
        assert!(validate(&[item("a", &[]), item("a", &[])]).unwrap_err().contains("used twice"));
        let mut long = item("a", &[]);
        long.condition = "x".repeat(MAX_CONDITION + 1);
        assert!(validate(&[long]).unwrap_err().contains("longer than"));
        let mut empty = item("a", &[]);
        empty.condition = " ".into();
        assert!(validate(&[empty]).unwrap_err().contains("no condition"));
        assert!(parse("{").unwrap_err().contains("not valid JSON"));
    }
}
