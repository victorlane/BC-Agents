use serde_json::json;


pub const GUIDE: &str = r#"BC Agents computer guide

BC Agents ships its own background window tool for macOS and Windows and does not need Orca. It can read and screenshot a chosen window, and click, type, scroll and drag in the background; run capabilities first to check what this computer actually supports.
On Windows: apps are named by their program (notepad, Code, pid:1234) instead of a bundle ID; background clicks and keys are posted to the window (some apps, such as browsers, ignore posted input: use an element's own action, set-value, or --restore-window); key combinations with modifiers and drags need --restore-window; JPEG screenshots and type-text --element-index are not available, and an action's read-back is the full tree.
The person and the agent share this computer: prefer background routes that do not interrupt the person. Ordinary background reads, clicks, set-value, type-text, key presses and scrolling go through accessibility or are delivered to the target process/window: they do not switch apps, move the real mouse or touch the clipboard; some routes briefly borrow window focus inside the target app, and the app may open windows on its own.
Only --restore-window, --foreground-fallback and paste-text (clipboard) interrupt the person. They run only once the person has not touched keyboard or mouse for 10 seconds (by default wait up to 90 seconds; --idle-wait-ms changes it); otherwise they return user_active and the request is not sent. Afterwards the previous app, focused window and mouse position are restored, and result.foregroundRestore reports how it went. On user_active, use a background route or try again later; do not remove the gate, switch tools or retry over and over. foreground_disabled means the person has forbidden the foreground: only background routes are allowed.
In a multi-step foreground flow (such as renaming in Finder or a file chooser), a middle step may add --keep-foreground to keep the foreground for now (the mouse is still restored); leave it off the last step so the foreground is handed back.
To get just a screenshot, use get-app-state --app <app> --window-id <ID> --background-only and open the returned screenshot path; no click or foreground restore is needed.

Prefer the app's own API/CLI; use this tool only when the interface must be operated. Run capabilities and list-apps first, then list-windows --app <app> to list windows.
Web pages have a DOM route: read bca browser guide first and handle browser content with it; system windows still follow this guide. If the helper is missing or permissions are unclear, run bca computer doctor first; the check does not open a permission prompt.
Every subcommand below is called through bca computer, for example:
  bca computer capabilities --json
  bca computer list-windows --app com.apple.TextEdit --json
  bca computer get-app-state --app com.apple.TextEdit --window-id <the ID just returned> --json
Choose the app and window explicitly with get-app-state --app <app> --window-id <ID>; with several windows do not rely on the default window, or use --window-index in the returned order.
list-windows returns each window's visibility. With a window ID you can read minimized windows, windows hidden with their app, or other offscreen windows that accessibility can reach in the background. A failed offscreen screenshot is reported separately; synthetic input such as coordinates needs the window on screen.
Read the target window first, then choose the next step from the new observation each action returns; after delays, navigation, window switches or when the target is unclear, run get-app-state again. Do not guess indexes or use indexes from another conversation.
Use type-text --element-index N to type into a writable text element you just read. It writes only that element, and the receipt gives targetElementIndex and the read-back state. If the element changed, is not writable or the helper is too old, the command returns an error.
snapshot.treeDiff:true on an action's read-back means a diff: ~ marks changed lines, - marks removed lines, and No change means the element tree did not change; elements not listed keep their state from baselineSnapshotId, and indexes are not renumbered. Without treeDiff, read it as the full tree.
When you need the full tree, use get-app-state or --full-tree on an action; additions, moves, structural changes or a missing reliable baseline return the full tree automatically. The action after a --match/--limit/--role/--within filter also returns the full tree. Text and file conditions are always judged on a full observation; absence from a diff never counts as gone.
BCA_ID separates operation contexts by default; external terminals or concurrent calls should each pass --session <name>.

Run one interface-changing action at a time, and wait for its JSON receipt and the new observation before deciding the next step; do not batch blind actions or retry automatically.
State the interface postcondition with --wait-for / --wait-for-gone and --timeout-ms; they only repeat the observation and never redo the action.
--wait-for-enabled judges from accessibility whether the matched element is enabled. --wait-for-window matches window titles; on an action it requires a new window ID in the same app process.
For file tasks, check the result with absolute paths in --expect-path / --expect-missing-path; a path existing does not prove the content is right or the work is done.
ok:true does not mean the task is done; check action.verification, result.postcondition and the actual read-back. With taskCompletion:not_checked you cannot claim completion.

Screenshots are saved as local files: result.screenshot.path in the response gives the screenshot path, not the image itself.
The calling agent must open that path with its own image-reading tool and look at the screenshot; having the path does not mean it has been seen, and this command does not open the image for the agent.
Use --no-screenshot when no screenshot is needed. --screenshot-format png|jpeg, --screenshot-scale and --screenshot-max-edge control the screenshot. Convert screenshot pixel coordinates with the returned scaleX and scaleY.

When uploading a file, first check the local absolute path and the target site. After the chooser opens, run list-windows again and read it by the chooser's own window ID; the web page's element tree underneath does not stand for the chooser. If the foreground is needed, use --restore-window only within existing permission, subject to the idle gate above.
In a standard macOS chooser, CmdOrCtrl+Shift+G opens the path field; once the new path window appears, read its focused input, write the full path with set-value --value-stdin and check the read-back. Return only confirms the path; then read the original chooser again, and click Open once only after confirming the single selected file row matches the expected file name and Open is enabled.
Finally go back to the web page and check the attachment's file name, size and upload done/error state. The chooser closing does not mean the upload is done, much less that the application was submitted. If a button seems to have had no effect, check for new windows and attachments first; without a done state, do not click blindly or upload again. If the page does not show the upload state, leave it unknown and ask the person to check.

On ok:false, read error, action and postcondition first; postcondition_timeout, a lost connection or an unverified result cannot be claimed as success.
observation_failed can happen after the action already ran; if there is an action receipt, do not repeat the action: run get-app-state again first, then decide how to recover.
No action receipt does not prove the action did not happen either; with a lost connection or an unknown result, observe first as well. result.recovery is a suggested next step; it never recovers or redoes the action by itself.
snapshot.foreground records which app was in front when the read-back was sampled: target_app, other_app or unknown. If a temporary edit field disappeared and the foreground has changed, observe again and pick the target again before the next step; do not treat delivered keys as a successful edit. This state is not a promise to hold the foreground; after foreground-fallback the previous app is still restored.
On permission errors run permissions first and ask the person to grant access in System Settings; do not click the permission prompt for them. If needed, use stop to stop the current helper process.

Background is the default. Use --restore-window only when the background route really does not work and the person allows taking the foreground, and stay within the task's permission; for paste-text, consider type-text --element-index or set-value first.
When the person asks not to be interrupted at all, add --background-only explicitly. This mode first checks that the helper supports it, and allows only reads and string set-value on text fields/text areas; foreground restore, clicks, secondary actions, key presses, typing/pasting, scrolling and dragging are refused before they run. It never falls back to the system clipboard or synthetic input, and later waits keep the same limits. An old helper that does not know this mode is not sent the target request.
These refusals come from the strict mode's conservative allowlist and do not mean ordinary background lacks the ability: a click may open a native dialog, some typing/dragging depends on temporary window focus, and pasting may take the clipboard; scrolling is left out of the first allowlist as a whole, not because every scroll interrupts. After a strict-mode refusal, do not drop the flag, switch to another tool or take a foreground route to get around the person's request not to be interrupted.
Strict background mode only limits BC Agents' input routes; the app may still show interface on its own in response to text changes. It gives no DOM access to minimized windows and does not restore a broken Chrome host connection. For real web submissions and uploads, prefer an authorized browser page interface.
--foreground-fallback is only for get-app-state with a wait condition, and only when switching the foreground has been explicitly allowed; it only adds a read and never redoes an action. It is skipped while the person is using the computer, and postcondition.foregroundFallbackSkipped records user_active.
Submitting forms, sending messages, buying, deleting and handling sensitive authorization must stay within the explicit permission the current task already has; when the result is uncertain, observe first and do not retry blindly."#;

pub fn run(args: &[String]) -> Result<(), String> {
    let guide = GUIDE;
    match args {
        [] => println!("{guide}"),
        [flag] if flag == "--json" => println!("{}", serde_json::to_string_pretty(&json!({"version": 1, "guide": guide})).map_err(|e| e.to_string())?),
        _ => return Err("computer guide only takes --json".into()),
    }
    Ok(())
}
