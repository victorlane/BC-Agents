# Agent logos

The agent cards on Get Started and the Setup Checklist show these marks. Each file is named after the agent's id in
`src/agents_spec.rs` and is a single-colour SVG: the app colours it with the brand colour when the agent is installed
and with the theme's muted colour when it is not (`crates/bca-ui/src/agentcards.rs`).

Source: [Simple Icons](https://github.com/simple-icons/simple-icons) 16.39.0 (npm `simple-icons`), licensed
[CC0 1.0 Universal](https://github.com/simple-icons/simple-icons/blob/develop/LICENSE.md). The files are copied
unchanged; the brand colours in `agentcards.rs` are Simple Icons' `hex` values.

| File | Simple Icons slug | Colour |
| --- | --- | --- |
| `claude.svg` | `claudecode` | `#D97757` |
| `codebuddy.svg` | `codebuddy` | `#6C4DFF` |
| `kimi.svg` | `kimi` | `#000000` |
| `qwen.svg` | `qwen` | `#6950EF` |
| `opencode.svg` | `opencode` | `#000000` |
| `pi.svg` | `pi` | `#000000` |
| `gemini.svg` | `googlegemini` | `#8E75B2` |
| `cursor-agent.svg` | `cursor` | `#000000` |

Black marks use the theme's text colour, so they stay visible in dark mode. Agents without a Simple Icons mark (Codex,
Antigravity, StepFun, Aider, Goose, Amp, Factory Droid, GitHub Copilot CLI, Crush, and agents from `agents.json`) get
a neutral tile with their initial. Simple Icons has no OpenAI mark, and its GitHub Copilot mark is MIT-licensed
rather than CC0, so neither is used.

The logos are trademarks of their owners. Simple Icons' CC0 covers the SVG files, not the trademarks; they are shown
here only to name the agent each card is for.
