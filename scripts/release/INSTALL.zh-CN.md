# BC Agents {{VERSION}} 预发布包 · Apple Silicon

这是 App、CLI 和可选电脑操作辅助程序的配套版本。不要覆盖正在运行的 App；安装前退出 BC Agents 并保留旧 App/CLI 备份，现有会话和设置目录无需删除。

以后升级：这一版起 BC Agents 能在 App 里更新自己（菜单 BC Agents →「检查更新…」，打开后每天也会悄悄查一次），App 自带的 CLI 和已装的电脑操作组件随之更新；只有另装在 `~/.cargo/bin` 的 CLI 要从新包里重装。

1. 在下载目录运行 `shasum -a 256 -c SHA256SUMS`，解压后在本目录再次运行同一命令。
2. 通过 Finder 将 `BC Agents.app` 放到 `~/Applications`，首次安装需创建该目录。
3. 可选：要在终端里直接用 `bca` 命令时，在本目录安装匹配 CLI。App 自带同版命令行（`BC Agents.app/Contents/Resources/bin/bca`），对话状态、提醒和项目经理不需要这一步：

   ```sh
   mkdir -p "$HOME/.cargo/bin"
   install -m 755 bin/bca "$HOME/.cargo/bin/bca"
   rm -rf "$HOME/.cargo/bin/web" && ditto bin/web "$HOME/.cargo/bin/web"
   ```

4. 不用先装别的：BC Agents 自带 tmux（`Contents/Resources/bin/tmux`，只在没装 tmux 时用），预构建 App 也不需要 Rust。打开 App 后，第一屏会找出这台 Mac 上的 Agent 和项目；缺 Agent 时点「安装」，它的官方安装命令会在 BC Agents 的终端标签里运行，看得到进度（用 npm 装的 Agent 要先有 Node.js）；再勾选项目、点「开始」。以后在 BC Agents 菜单的「准备情况…」里还能处理登录、浏览器、电脑操作和通知，每项一个按钮。权限默认「按 Agent 自己的设置」，引导里的「免确认」开关默认关着。连接另一台 Mac 时才需要 [远程安装与配对](docs/REMOTE-RELAY.zh-CN.md)。此包用 Apple 开发者证书（Developer ID）签名并经 Apple 公证，首次打开时 macOS 只问一次是否打开。0.4.6 及更早的版本用的是 BC Agents 自己的证书：从那里升级上来，要给电脑操作组件重新打开一次辅助功能和屏幕录制，之后各版签名相同，授权保留。
5. StepFun 使用 Step Plan 订阅入口，另需 Node.js 20.6+、独立 Pi 0.73.1 和密钥设置，见 [STEPFUN.md](docs/STEPFUN.md)。这些运行时与密钥不在包内。桌面密钥库兼容要求也在该文档中；CLI 支持环境注入。

可选电脑操作：在「准备情况…」里点电脑操作的「设置」，会把 BC Agents 自带的辅助程序放进 `~/Applications` 并打开授权窗口（第一次运行 `bca computer` 命令或 `bca computer install` 也会这样放）。手动的做法：先备份已有 `~/Applications/BC Agents Computer Use.app`；替换前用已安装 CLI 执行 `bca computer stop` 停止转接程序，再通过 Finder 将 `helpers/BC Agents Computer Use.app` 放到 `~/Applications`。不要从包内直接启动开发副本。运行 `bca computer doctor` 查看状态，需要时再运行 `bca computer permissions`，由本人设置辅助功能与屏幕录制权限。见 [使用指南](docs/COMPUTER-USE.md)。不使用电脑操作可跳过。

`scripts/autopilot.py` 是独立后台托管入口，需 Python 3.9+、已登录 Codex 和审阅后的本轮配置；只支持现有 Codex 会话，不支持 StepFun 托管。安装不会启动托管，见 [AUTOPILOT.md](docs/AUTOPILOT.md)。Browser Use 的运行时在第一次使用时自动安装（也可运行 `bca browser install`，或在「准备情况」里点浏览器的「设置」），需要 Node.js 20+，见 [BROWSER-USE.md](docs/BROWSER-USE.md)。 `bca web` 网页任务池的运行文件在 `bin/web`，随 CLI 一起安装；另需 Node.js 18+ 和本机已运行的 Playwright 无界面 Chromium 服务端，见 [WEB-POOL.md](docs/WEB-POOL.md)。

本包不含账号、项目、会话、设备身份、服务器凭证、Pi/Node 或浏览器运行时。原生首次安装、真实远端 Mac 和跨国输入仍需在目标设备确认；本版本不自动升级云中继或其他设备。
