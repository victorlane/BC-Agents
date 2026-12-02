# BC Agents web：多个 Agent 并行查网页

`bca web` 让几个 Agent 同时在各自独立的无界面网页里查资料。同时开几个由本机空闲内存决定，满了自动排队，Agent 查完自己释放。它不接管你自己的浏览器，也不保留登录；需要可见窗口、登录状态或截图时用 [`bca browser`](BROWSER-USE.md)。

## 安装与启动

需要 Node.js 18+，以及一个本机已在运行的 Playwright 无界面 Chromium 服务端（例如 `chromium.launchServer({ headless: true, port: 9339, wsPath: 'pw' })`）。`bca web` 不自行下载或启动浏览器。

```bash
cargo install --path . --locked --force
npm --prefix web ci --ignore-scripts      # 只装一个固定版本的 playwright-core
bca web serve --endpoint ws://127.0.0.1:9339/pw
```

安装包里 `bca` 旁边的 `web/cli.mjs` 会被优先使用；也可用 `BCA_WEB_RUNTIME` 指定。运行目录默认 `~/.bca/web`，可用 `BCA_WEB_HOME` 切换。客户端与服务端的 Playwright 版本须一致。

## 本机与内网地址

任务页默认打不开本机和内网地址：回环（`127.0.0.0/8`、`localhost`、`::1`）、私网（`10/8`、`172.16/12`、`192.168/16`、`100.64/10`、`fc00::/7`）、链路本地与云元数据（`169.254.0.0/16`，含 `169.254.169.254`；`fe80::/10`、`fd00:ec2::254`）、`0.0.0.0`、组播与保留段，以及这些地址的 IPv6 写法（`::ffff:127.0.0.1`、NAT64、6to4）。

每个任务页的全部网络请求都经服务自带的本机代理：它自己解析域名，判定地址后只连这个已判定的地址。所以不只第一个网址，跳转、重定向、页面里的图片、框架、脚本请求，以及解析时才指向内网的域名，都到不了这些地址。`open` 或 `navigate` 被拦时返回 `ADDRESS_BLOCKED`（换页时为 `navigation_failed` 并带 `code:"ADDRESS_BLOCKED"`），任务仍可继续用。

确需打开本机页面（例如自己的开发服务器）时，由本人在启动服务时明确放行，默认关闭：

```bash
BCA_WEB_ALLOW_LOCAL=127.0.0.1:3000,localhost:5173 bca web serve --endpoint ws://127.0.0.1:9339/pw
bca web serve --endpoint ws://127.0.0.1:9339/pw --allow-local 127.0.0.1:3000
```

每项是 `主机:端口` 或只写 `主机`（任意端口），逗号分隔；`*` 放行全部本机与内网地址，只在完全信任任务内容时使用。

## 能同时开几个

取当前可用内存的四分之一，按每个任务 256 MiB 折算，再不超过 CPU 核数，至少 1 个。例如 32 GB、10 核、约七成内存空闲时为 10 个。`bca web status` 的 `capacity` 显示上限、依据、已用和排队数；`BCA_WEB_MAX_TASKS`（1 到 32）可固定上限。

满额时 `open` 最多排队 30 秒，有任务释放或内存回升就继续，仍满返回 `CAPACITY_REACHED`；加 `"wait":false` 不排队。

## 一个 Agent 的查资料流程

每条请求是一行 JSON，经 stdin 传入：`printf '%s\n' '<JSON>' | bca web request`。

1. `{"method":"open","task":"t1","url":"https://..."}`：建本任务自己的独立页面。
2. `{"method":"join","task":"t1","label":"A"}` 得到 `actorId`；`{"method":"claim","task":"t1","actorId":"..."}` 得到 `lease`。
3. 读：`{"method":"find",...,"queries":["关键词"],"scope":{"role":"main","name":""}}` 只返回关键词附近的正文片段与来源网址；`observe` 返回页面结构（ARIA）。
4. 换页：`{"method":"act",...,"requestId":"nav-1","sequence":1,"operation":{"type":"navigate","url":"..."}}`。
5. 查完：`{"method":"close","task":"t1","actorId":"...","lease":{...},"discard":true}` 自行释放，排队的任务随即继续。

页面响应开始就算打开成功，最多再等 5 秒加载；`loaded:false` 表示仍在加载，已到正文可读。页面头部资源迟迟不到、正文区域建不起来时，`find` 改读已收到的 HTML 正文（返回 `source:"html"`），不执行脚本；`observe` 返回 `PAGE_NOT_READY`。跳转失败返回 `navigation_failed`，读取超时返回 `READ_FAILED`，都不影响任务继续使用。

## 填写、点击与本人控制

`fill_form`（textbox）和 `click` 需要当前观察里唯一出现的 role/name，并绑定到观察当时的控件。观察和动作回执带有 `pageId` 与 `documentId`。页面重载或旧控件被替换时，派发前拦下的动作返回 `phase:"not_dispatched"`，可重新观察，再用新的 `requestId` 和下一个 `sequence` 操作。

动作开始后结果不明会返回 `phase:"outcome_unknown"`，任务暂停，旧动作不自动重发。由本人用 `bca web request --control` 核对后 `resume` 或 `close`。同一任务可由多个执行者排队交接（`wait`、`yield`），旧执行者交出后不能再写。

页面卡在脚本里不响应时，读取和派发前检查最多等 5 秒，返回 `PAGE_UNRESPONSIVE`（`not_dispatched`），任务不会一直处于在途。仍有调用在途时，本人可用 `close` 加 `"force":true` 强制释放。任务和排队者很多时 `status` 会分页并标 `truncated:true`，用返回的 `nextCursor` 以 `{"method":"status","cursor":N}` 取下一页；加 `"task":"t1"` 查看单个任务的完整状态。正文、观察和未建成主体时的 HTML 超过上限时在传回前就拒绝（观察按页面内估算的快照大小，HTML 等接收完按最终大小）。打开超时后迟到的页面在浏览器确认关闭前仍占额度，`status` 的 `cleanup` 列出它们；本人可用 `{"method":"cleanup"}`（`--control`）重试关闭。

本工具只记录任务和页面编号及执行阶段，不保存页面正文、填写内容、Cookie 或截图。运行目录在启动时收紧为 `0700`，`control.json` 和 socket 为 `0600`，`control.json` 整份写入。它不是多用户安全沙箱：同一系统用户的程序都能访问本机控制入口。
