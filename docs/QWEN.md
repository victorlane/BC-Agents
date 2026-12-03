# Qwen Code / Bailian Token Plan

The current source adds Qwen Code to the new-task and add-session pickers, including model selection, lifecycle status and exact-session resume. Existing release packages do not include it yet; update the app and CLI together when building from source.

Provide your own Qwen Code CLI and subscription. This integration uses Qwen Code 0.27.4 and pins the Bailian Token Plan endpoint `https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1`. It does not fall back to a pay-as-you-go endpoint or accept credential/base-URL overrides in extra launch arguments.

Credentials are read in order from the process's `DASHSCOPE_API_KEY`, then an optional user-managed `~/.config/secrets/dashscope.env`, then a compatible `$HOME/.local/bin/hk run 'Qwen · BC Agents' -- ...` launcher. The env file accepts `DASHSCOPE_API_KEY=...`, optionally prefixed by `export ` and enclosed in matching quotes. Its contents are parsed, never executed. The file is plaintext, should be mode `600`, and is not created by BC Agents. hk is not bundled; use environment or file configuration if you do not have it.

The file option covers desktop/tmux launches that do not inherit interactive shell configuration. The key value is not written into generated model settings, command arguments or the repository. After setup, run:

```sh
bca qwen
bca qwen --model qwen3.8-flash
```

or select Qwen Code in the "+" picker.

The default model is `auto`. The embedded catalog also lists Qwen4 Max, Qwen4 Max Preview, Qwen3.8 Max and Qwen3.8 Flash; access depends on the account and plan, and the list is not a claim that every model has been exercised online. Resume keeps the exact conversation and chosen model.

The launcher uses `--approval-mode yolo`, allowing file and command tools without individual approval. Configuration, sessions and hooks use an isolated `BCA_HOME/qwen` directory. Automatic updates, telemetry and usage statistics default to off; project AGENTS.md, CLAUDE.md and QWEN.md remain available. Subscription quota, transcript search, daily usage statistics and dedicated autopilot are not integrated.
