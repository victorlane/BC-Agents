//! The tab bar (tmux status line): page names, each page's status dots, and the waiting count on the right.

/// A page's name: one agent's name, two joined with ` + `, more as "first name +N". A page with no agent is `home`.
pub fn page_name(names: &[String]) -> String {
    match names {
        [] => "home".to_string(),
        [one] => one.clone(),
        [a, b] => format!("{a} + {b}"),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    }
}

/// One dot per agent pane. `#{@bca_status}` is the option `bca hook` sets on the pane;
/// a pane without it (the sidebar, the home shell) draws nothing.
/// Commas in the format can only be `#{?}` separators, so each colour sets one attribute at a time.
fn status_dots() -> String {
    let by_status = |status: &str, mark: &str, otherwise: &str| format!("#{{?#{{==:#{{@bca_status}},{status}}},{mark},{otherwise}}}");
    let dot = by_status(
        "needs_approval",
        "#[fg=yellow]●",
        &by_status(
            "needs_reply",
            "#[fg=brightblue]●",
            &by_status("running", "#[fg=green]●", &by_status("exited", "#[fg=colour240]×", "#[fg=colour245]○")),
        ),
    );
    format!("#{{P:#{{?#{{@bca_status}},#{{?pane_dead,#[fg=colour240]×,{dot}}},}}}}")
}

/// `window-status-format`: one dot per agent pane on the page, then the page name.
pub fn window_status_format() -> String {
    format!("{}#[fg=colour244] #W", status_dots())
}

/// `window-status-current-format`: the same, with the current page's name bold and bright.
pub fn window_status_current_format() -> String {
    format!("{}#[fg=colour255,bold] #W", status_dots())
}

/// What `bca tally` prints: the counts needing approval and needing a reply, with tmux colour marks; empty when both are zero.
pub fn tally_text(approval: usize, reply: usize) -> String {
    let parts: Vec<String> = [
        (approval, "yellow", "Needs approval"),
        (reply, "brightblue", "Needs reply"),
    ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, colour, label)| format!("#[fg={colour}]{label} {count}#[default]"))
        .collect();
    parts.join("  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn page_name_one_two_many() {
        assert_eq!(page_name(&names(&["claude-a"])), "claude-a");
        assert_eq!(page_name(&names(&["claude-a", "codex-b"])), "claude-a + codex-b");
        assert_eq!(page_name(&names(&["claude-a", "codex-b", "sh-c"])), "claude-a +2");
        assert_eq!(page_name(&names(&["a", "b", "c", "d", "e"])), "a +4");
    }

    #[test]
    fn page_without_agents_is_home() {
        assert_eq!(page_name(&[]), "home");
    }

    /// The branch text of `#{==:#{@bca_status},<status>},<branch>` in a format string.
    fn branch_after<'a>(format: &'a str, status: &str) -> &'a str {
        let marker = format!("#{{==:#{{@bca_status}},{status}}},");
        let start = format.find(&marker).unwrap_or_else(|| panic!("no {status} branch in the format")) + marker.len();
        format[start..].split(',').next().unwrap()
    }

    #[test]
    fn every_status_has_its_colour_branch() {
        for format in [window_status_format(), window_status_current_format()] {
            assert_eq!(branch_after(&format, "needs_approval"), "#[fg=yellow]●");
            assert_eq!(branch_after(&format, "needs_reply"), "#[fg=brightblue]●");
            assert_eq!(branch_after(&format, "running"), "#[fg=green]●");
            assert_eq!(branch_after(&format, "exited"), "#[fg=colour240]×");
            // Starting and idle have no branch of their own and fall to the default grey hollow dot; a dead pane comes first
            assert!(format.contains("#{?pane_dead,#[fg=colour240]×,"), "{format}");
            assert!(format.contains("#[fg=colour245]○"), "{format}");
            assert!(format.starts_with("#{P:"), "{format}");
        }
    }

    #[test]
    fn braces_are_balanced() {
        for format in [window_status_format(), window_status_current_format()] {
            let open = format.matches("#{").count();
            let close = format.matches('}').count();
            assert_eq!(open, close, "{format}");
        }
    }

    #[test]
    fn current_page_name_is_bold_and_bright() {
        assert!(window_status_current_format().ends_with("#[fg=colour255,bold] #W"));
        assert!(window_status_format().ends_with("#[fg=colour244] #W"));
    }

    #[test]
    fn tally_cases() {
        assert_eq!(tally_text(0, 0), "");
        assert_eq!(tally_text(2, 0), "#[fg=yellow]Needs approval 2#[default]");
        assert_eq!(tally_text(0, 3), "#[fg=brightblue]Needs reply 3#[default]");
        assert_eq!(tally_text(1, 4), "#[fg=yellow]Needs approval 1#[default]  #[fg=brightblue]Needs reply 4#[default]");
    }
}
