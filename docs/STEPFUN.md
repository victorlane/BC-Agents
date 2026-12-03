# StepFun Step Plan

Select StepFun when creating a task or adding a session. It uses the Step Plan subscription endpoint `https://api.stepfun.ai/step_plan/v1`, defaults to Step 3.7 Flash and also offers Step 3.5 Flash and Step 5 Preview, subject to your plan. There is no pay-as-you-go fallback. Session status and exact-session resume are supported.

Step 5 Preview uses a 500,000-token context window; both Flash models retain 128,000 tokens. The output limit remains 8,192 tokens. After installing a CLI containing this fix, exit and resume the session to load the new window. The CLI regenerates the extension on every launch, so manual edits to the generated file do not persist.

Install Node.js 20.6+ and prepare a separate Pi 0.73.1 runtime for this entry (it does not replace existing `pi` or `step` commands):

```sh
npm install --prefix "$HOME/.local/share/bca/stepfun" --no-audit --no-fund --ignore-scripts @mariozechner/pi-coding-agent@0.73.1
```

StepFun's Install button in the Setup Checklist and on the first screen runs that command; without Node.js, BC Agents first downloads its own (see `bca node help`).

Inject `STEP_API_KEY` through a trusted local secret manager before running `bca stepfun`; never put a key in command arguments, repository or session files. When that environment variable is absent, the desktop launcher calls `$HOME/.local/bin/hk run 'StepFun · BC Agents' -- ...`, requiring your own compatible vault setup with an entry for `STEP_API_KEY`. hk is not distributed or installed by BC Agents. Standalone CLI use supports environment injection without hk.

Update the app and CLI together. The isolated runtime state and sessions live under `BCA_HOME/stepfun`. Automatic Pi extension/skill/theme discovery is disabled and only the BC Agents status extension is loaded; project AGENTS.md / CLAUDE.md are still read. Pi controls its built-in file and command tools. Subscription quota, pricing, transcript search, daily usage and autopilot are not integrated. Pi's dollar-cost field does not represent the subscription balance.
