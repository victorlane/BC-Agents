// BC Agents' status extension for Pi. BC Agents writes this file under BCA_HOME at every start and adds it with
// `--extension`; edits here are overwritten. It only reports to `bca hook pi <event>` while Pi runs as a BC Agents
// agent (BCA_ID set). The user's own extensions, providers and settings load as usual.
import { spawn } from "node:child_process";

const BCA = "__BCA_BIN__";
const HOOK_TIMEOUT = 5000;
const KILL_GRACE = 2000;

export default function (pi) {
  // A pi started from inside this agent (its bash tool) inherits BCA_ID; only the outermost one reports.
  const owner = process.env.BCA_STATUS_OWNER;
  if (!process.env.BCA_ID || (owner && owner !== String(process.pid))) return;
  process.env.BCA_STATUS_OWNER = String(process.pid);

  let queue = Promise.resolve();
  // A hook gets HOOK_TIMEOUT, then SIGTERM, then SIGKILL after KILL_GRACE; the queue moves on regardless, so a
  // hook that ignores SIGTERM (or a child of it holding the pipe) cannot hold up the ones after it.
  function send(event, input) {
    return new Promise((resolve) => {
      let child;
      try {
        child = spawn(BCA, ["hook", "pi", event], { stdio: ["pipe", "ignore", "ignore"] });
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
      child.stdin.on("error", () => {}); // The hook may exit before reading when the agent was removed.
      child.stdin.end(JSON.stringify(input));
    });
  }
  // Hooks are separate processes: one at a time keeps the order Pi emitted.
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
