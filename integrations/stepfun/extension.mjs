// BC Agents' StepFun provider and status extension for its isolated Pi runtime. `bca stepfun` writes this file
// under BCA_HOME/stepfun at every start; edits here are overwritten. The status part behaves like Pi's own
// (integrations/pi/bca-status.mjs): it only reports to `bca hook stepfun <event>` while running as a BC Agents
// agent, and only from the outermost session.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";

const HOOK_TIMEOUT = 5000;
const KILL_GRACE = 2000;

export default function (pi) {
  const catalog = JSON.parse(readFileSync(new URL("./catalog.json", import.meta.url), "utf8"));
  pi.registerProvider("stepfun", {
    baseUrl: "https://api.stepfun.ai/step_plan/v1",
    apiKey: "STEP_API_KEY",
    api: "openai-completions",
    models: catalog.map(({ id, label }) => ({
      id, name: label, reasoning: false, input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: id === "step-5-preview" ? 500000 : 128000, maxTokens: 8192,
      compat: { supportsStore: false, supportsDeveloperRole: false, maxTokensField: "max_tokens" },
    })),
  });

  // A StepFun session started from inside this agent (its bash tool) inherits BCA_ID; only the outermost one
  // reports, so a nested one cannot replace this agent's status or session.
  const bca = process.env.BCA_STEPFUN_BIN;
  const owner = process.env.BCA_STATUS_OWNER;
  if (!process.env.BCA_ID || !bca || (owner && owner !== String(process.pid))) return;
  process.env.BCA_STATUS_OWNER = String(process.pid);

  // A hook gets HOOK_TIMEOUT, then SIGTERM, then SIGKILL after KILL_GRACE; the queue moves on regardless.
  // Failures stay silent: anything written here would land in Pi's terminal UI.
  function send(event, input) {
    return new Promise((resolve) => {
      let child;
      try {
        child = spawn(bca, ["hook", "stepfun", event], { stdio: ["pipe", "ignore", "ignore"] });
      } catch {
        return resolve();
      }
      let kill;
      const finish = () => { clearTimeout(term); clearTimeout(kill); resolve(); };
      const term = setTimeout(() => {
        try { child.kill("SIGTERM"); } catch {}
        kill = setTimeout(() => { try { child.kill("SIGKILL"); } catch {} finish(); }, KILL_GRACE);
      }, HOOK_TIMEOUT);
      child.on("error", finish);
      child.on("exit", finish);
      child.stdin.on("error", () => {}); // The hook may exit before it needs stdin when the agent was removed.
      child.stdin.end(JSON.stringify(input));
    });
  }
  // Hooks are separate processes: one at a time keeps the order Pi emitted.
  let queue = Promise.resolve();
  function hook(event, ctx, extra = {}) {
    const input = { session_id: ctx.sessionManager.getSessionFile(), ...extra };
    queue = queue.then(() => send(event, input));
    return queue;
  }

  // Why the session started (Pi's `reason`: startup, reload, new, resume, fork), passed on as `source`: a session
  // picked with /resume or forked has history to reopen even before the next prompt.
  pi.on("session_start", (event, ctx) => hook("SessionStart", ctx, typeof event?.reason === "string" ? { source: event.reason } : {}));
  pi.on("agent_start", (_event, ctx) => hook("UserPromptSubmit", ctx));
  pi.on("agent_end", (event, ctx) => {
    const messages = Array.isArray(event?.messages) ? event.messages : [];
    const last = [...messages].reverse().find((m) => m?.role === "assistant");
    const content = Array.isArray(last?.content) ? last.content : typeof last?.content === "string" ? [{ type: "text", text: last.content }] : [];
    const text = content.filter((c) => c?.type === "text" && typeof c.text === "string").map((c) => c.text).join("\n")
      || (last?.errorMessage ? `Error: ${last.errorMessage}` : "");
    return hook("Stop", ctx, text ? { last_assistant_message: text } : {});
  });
  // /new, /resume and /fork end this session and start another (session_start follows); only quitting is an end.
  pi.on("session_shutdown", (event, ctx) => (!event?.reason || event.reason === "quit") ? hook("SessionEnd", ctx) : undefined);
}
