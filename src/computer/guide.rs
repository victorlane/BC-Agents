use serde_json::json;

pub const GUIDE: &str = r#"BC Agents computer 使用指南

BC Agents 自带独立的 macOS 后台窗口工具，不依赖 Orca。可读取和截图指定窗口，并执行后台点击、输入、滚动和拖拽；先用 capabilities 核对本机实际支持。
本人和 Agent 共用这台 Mac：首选不打断本人的后台路径。普通后台读取、点击、set-value、type-text、按键和滚动通过辅助功能或目标进程／窗口派发，不切前台、不移动真实鼠标、不碰剪贴板；部分路径会临时借用目标应用内的窗口焦点，应用也可能自行弹窗。
会打断本人的只有 --restore-window、--foreground-fallback 和 paste-text（剪贴板）。它们只在本人已有 10 秒没碰键盘鼠标时执行（默认最多等 90 秒，--idle-wait-ms 可改），否则返回 user_active，请求不会发出；结束后还原原应用、聚焦窗口和鼠标位置，result.foregroundRestore 给出结果。user_active 时改用后台路径或稍后再试，不要去掉门槛、换工具或反复重试；foreground_disabled 表示本人禁止了前台，只能用后台路径。
多步前台流程（如 Finder 改名、文件选择框）中间一步可加 --keep-foreground 暂不还原前台（鼠标仍还原），最后一步不加，以便交还前台。
只需补截图时，使用 get-app-state --app <应用> --window-id <ID> --background-only，并打开返回的截图路径；不需要点击或恢复前台。

优先使用应用已有的 API/CLI；必须操作界面时才使用本工具。先运行 capabilities、list-apps，再用 list-windows --app <应用> 列出窗口。
网页有 DOM 控制入口：先读 bca browser guide；浏览器内容优先用它处理，系统窗口仍用本指南。辅助程序缺失或权限不明时先运行 bca computer doctor；诊断不会打开授权框。
以下子命令均通过 bca computer 调用，例如：
  bca computer capabilities --json
  bca computer list-windows --app com.apple.TextEdit --json
  bca computer get-app-state --app com.apple.TextEdit --window-id <刚返回的ID> --json
用 get-app-state --app <应用> --window-id <ID> 明确选择应用和窗口；多窗口时不要依赖默认窗口，也可按返回顺序使用 --window-index。
list-windows 会返回窗口 visibility。可用窗口 ID 后台读取最小化、随应用隐藏或其他辅助功能可访问的离屏窗口。离屏截图单独报告失败，坐标等合成输入要求窗口在屏。
先读取目标窗口，之后使用动作返回的新观察选择下一步；延迟、导航、切窗或目标不确定时重新 get-app-state。不要猜索引或使用其他对话的索引。
用 type-text --element-index N 向刚读到的可写文字控件输入。它只写指定控件，回执给出 targetElementIndex 和回读状态。控件已变化、不可写或辅助程序太旧时，命令返回错误。
动作回读的 snapshot.treeDiff:true 表示差量：~ 是变化行，- 是删除行，No change 表示控件树未变化；未列出的控件沿用 baselineSnapshotId 对应状态，索引不重排。没有 treeDiff 时按完整树读取。
需要完整树时使用 get-app-state 或动作 --full-tree；新增、移动、结构变化或缺少可靠基线时自动返回完整树。--match/--limit/--role/--within 筛选之后的下一动作也返回完整树。文字/文件条件始终用完整观察判断，不拿差量中的缺失判消失。
默认由 BCA_ID 隔离操作上下文；外部终端或并发调用应各自指定 --session <名字>。

每次只执行一个改变界面的动作，等待它的 JSON 回执和新观察后再决定下一步；不要批量盲目操作或自动重试。
用 --wait-for / --wait-for-gone 和 --timeout-ms 明确界面后置条件；它们只重复观察，不会重做动作。
--wait-for-enabled 根据辅助功能判断匹配控件是否可用。--wait-for-window 按窗口标题匹配；用于动作时要求在同一应用进程中出现新窗口 ID。
文件任务用绝对路径的 --expect-path / --expect-missing-path 核对结果；路径存在性不证明内容正确或业务完成。
ok:true 不等于任务完成；检查 action.verification、result.postcondition 和实际回读，taskCompletion:not_checked 不能宣称完成。

截图保存在本地文件，响应的 result.screenshot.path 给出 screenshot 路径，而不是图片内容。
调用 agent 必须用自己的图片读取工具打开该路径并查看截图；仅拿到路径不代表已经看过，本命令不会替 agent 打开图片。
不需要截图时使用 --no-screenshot。可用 --screenshot-format png|jpeg、--screenshot-scale 和 --screenshot-max-edge 控制截图。截图像素坐标按返回的 scaleX 和 scaleY 换算。

上传文件时，先核对本地绝对路径及目标站点。打开选择框后重新 list-windows，用选择框自己的窗口 ID 读取；不能用底下网页的控件树代表选择框。需要前台时须在已有授权内使用 --restore-window，并受上面的空闲门槛约束。
标准 macOS 选择框可用 CmdOrCtrl+Shift+G 打开路径框；发现新路径窗口后读取其聚焦输入框，用 set-value --value-stdin 写完整路径并核对回读。Return 只确认路径，再读取原选择框，确认唯一选中的文件行与预期文件名一致且 Open 可用，才点 Open 一次。
最后回到网页核对附件文件名、大小及上传完成/错误状态。选择框关闭不等于上传完成，更不等于申请提交。按钮疑似未生效时先检查新窗口和附件；没有完成状态不要盲点或重传。网页读取不到上传状态时保留未知，请本人核查。

ok:false 时先读 error、action 和 postcondition；postcondition_timeout、断线或未验证结果都不能宣称成功。
observation_failed 可能发生在动作已经执行之后；若存在 action 回执，不要重复该动作，先重新 get-app-state 观察，再决定恢复步骤。
没有 action 回执也不证明动作没有发生；断线或结果未知时同样先观察。result.recovery 是下一步建议，不会自动执行恢复或重做动作。
snapshot.foreground 记录回读采样时的前台：target_app、other_app 或 unknown。临时编辑框消失且前台已切换时，应重新观察和选定目标，再决定下一步；不要把已投递按键当成编辑成功。该状态不是前台占用承诺，foreground-fallback 结束后仍会恢复原应用。
权限错误先运行 permissions，并请本人在系统设置中授权；不要代点授权框。必要时用 stop 停止当前辅助进程。

默认后台操作。只有后台路径确实不行、本人允许接管前台时才使用 --restore-window，并在任务授权范围内操作；paste-text 先考虑 type-text --element-index 或 set-value。
本人要求严格不打断时，显式加 --background-only。该模式先核辅助程序确实支持，只允许读取及文本框／文本区域的字符串 set-value；前台恢复、点击、次要动作、按键、输入／粘贴、滚动和拖拽在执行前拒绝。不会使用系统剪贴板或合成输入兜底；后续等待仍保留相同限制。旧辅助程序不认识该模式时不发送目标请求。
这些拒绝来自严格模式的保守白名单，不表示普通后台没有对应能力：点击可能打开原生对话框，部分输入／拖拽依赖临时窗口焦点，粘贴可能占用剪贴板；滚动也被首版白名单整类排除，并非每次滚动都会打断。严格模式拒绝后，不得自行去掉参数、改用其他工具或前台路径绕过本人的不打断要求。
严格后台模式仅约束 BC Agents 的输入路径，应用响应文本变化仍可能自行显示界面；它不提供最小化窗口 DOM 能力，也不恢复失效的 Chrome 宿主连接。真实网页提交与上传优先使用已授权的浏览器页接口。
--foreground-fallback 只用于带等待条件的 get-app-state，也只应在前台切换已获明确授权时使用；它只补充读取，不重做动作。本人在用电脑时跳过，postcondition.foregroundFallbackSkipped 记为 user_active。
提交表单、发送消息、购买、删除及处理敏感授权须在当前任务已有的明确授权范围内；结果不确定时先观察，不盲目重试。"#;

pub const GUIDE_EN: &str = r#"BC Agents computer guide

BC Agents ships its own macOS background window tool and does not need Orca. It can read and screenshot a chosen window, and click, type, scroll and drag in the background; run capabilities first to check what this Mac actually supports.
The person and the agent share this Mac: prefer background routes that do not interrupt the person. Ordinary background reads, clicks, set-value, type-text, key presses and scrolling go through accessibility or are delivered to the target process/window: they do not switch apps, move the real mouse or touch the clipboard; some routes briefly borrow window focus inside the target app, and the app may open windows on its own.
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
    let guide = crate::lang::tr(GUIDE, GUIDE_EN);
    match args {
        [] => println!("{guide}"),
        [flag] if flag == "--json" => println!("{}", serde_json::to_string_pretty(&json!({"version": 1, "guide": guide})).map_err(|e| e.to_string())?),
        _ => return Err(crate::lang::tr("computer guide 只接受 --json", "computer guide only takes --json").into()),
    }
    Ok(())
}
