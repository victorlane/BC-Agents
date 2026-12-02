// BC Agents' status plugin for opencode. BC Agents writes this file under BCA_HOME at every start and names it in
// OPENCODE_CONFIG_CONTENT, which opencode merges over the user's own config; edits here are overwritten. It only
// reports to `bca hook opencode <event>` while opencode runs as a BC Agents agent (BCA_ID set).
import { spawn } from "node:child_process";

const BCA = "__BCA_BIN__";
const HOOK_TIMEOUT = 5000;
const KILL_GRACE = 2000;
// Text kept for messages not yet known to be the latest assistant message of their session (parts can arrive
// before their message). Older ones are dropped first; the latest assistant message of each session is kept.
const MAX_UNCLAIMED_TEXTS = 32;

export const BcaStatus = async () => {
  // An opencode started from inside this agent (its bash tool) inherits BCA_ID and this plugin; only the
  // outermost one reports.
  const owner = process.env.BCA_STATUS_OWNER;
  if (!process.env.BCA_ID || (owner && owner !== String(process.pid))) return {};
  process.env.BCA_STATUS_OWNER = String(process.pid);

  let queue = Promise.resolve();
  // A hook gets HOOK_TIMEOUT, then SIGTERM, then SIGKILL after KILL_GRACE; the queue moves on regardless, so a
  // hook that ignores SIGTERM (or a child of it holding the pipe) cannot hold up the ones after it.
  function send(event, input) {
    return new Promise((resolve) => {
      let child;
      try {
        child = spawn(BCA, ["hook", "opencode", event], { stdio: ["pipe", "ignore", "ignore"] });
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
      child.stdin.on("error", () => {});
      child.stdin.end(JSON.stringify(input));
    });
  }
  // Hooks are separate processes: one at a time keeps the order opencode emitted. Not awaited by the event
  // handler, so opencode never waits on BC Agents.
  function hook(event, input = {}) {
    queue = queue.then(() => send(event, input));
  }

  const children = new Set(); // sub-agent sessions (they have a parent): never the agent's own status
  const lastAssistant = new Map(); // sessionID -> id of its latest assistant message
  const texts = new Map(); // messageID -> Map(partID -> text): only each session's latest assistant message, plus a few unclaimed
  const busy = new Set();
  const failed = new Map(); // sessionID -> error text of the turn, or "abort"

  hook("SessionStart"); // the TUI is up; a session is created only with the first prompt

  return {
    event: async ({ event }) => {
      const p = event.properties ?? {};
      const sid = p.sessionID ?? p.info?.sessionID ?? p.part?.sessionID;
      if (event.type === "session.deleted") {
        const id = p.info?.id;
        texts.delete(lastAssistant.get(id));
        for (const set of [children, busy]) set.delete(id);
        for (const map of [lastAssistant, failed]) map.delete(id);
        return;
      }
      if (event.type === "session.created" || event.type === "session.updated") {
        if (p.info?.parentID) children.add(p.info.id);
        else if (event.type === "session.created") hook("SessionStart", { session_id: p.info?.id, source: "startup" });
        return;
      }
      if (!sid || children.has(sid)) return;
      switch (event.type) {
        case "message.updated":
          if (p.info?.role !== "assistant") texts.delete(p.info?.id); // The person's own prompts are never reported.
          else if (lastAssistant.get(sid) !== p.info.id) {
            texts.delete(lastAssistant.get(sid));
            lastAssistant.set(sid, p.info.id);
          }
          return;
        case "message.part.updated":
          if (p.part?.type === "text" && !p.part.synthetic && p.part.messageID) {
            if (!texts.has(p.part.messageID)) {
              texts.set(p.part.messageID, new Map());
              const latest = new Set(lastAssistant.values());
              const unclaimed = [...texts.keys()].filter((id) => !latest.has(id));
              while (unclaimed.length > MAX_UNCLAIMED_TEXTS) texts.delete(unclaimed.shift());
            }
            texts.get(p.part.messageID).set(p.part.id, p.part.text ?? "");
          }
          return;
        case "session.status":
          if (p.status?.type === "busy" && !busy.has(sid)) {
            busy.add(sid);
            failed.delete(sid);
            hook("UserPromptSubmit", { session_id: sid });
          }
          return;
        case "session.error": {
          const e = p.error ?? {};
          failed.set(sid, e.name === "MessageAbortedError" ? "abort" : String(e.data?.message ?? e.name ?? "error"));
          return;
        }
        case "session.idle": {
          busy.delete(sid);
          const error = failed.get(sid);
          failed.delete(sid);
          if (error === "abort") return hook("Interrupt", { session_id: sid });
          const parts = texts.get(lastAssistant.get(sid));
          const text = parts ? [...parts.values()].join("\n").trim() : "";
          const message = text || (error ? `Error: ${error}` : "");
          return hook("Stop", { session_id: sid, ...(message ? { last_assistant_message: message } : {}) });
        }
        case "permission.asked":
          return hook("PermissionRequest", {
            session_id: sid,
            tool_name: p.permission,
            tool_input: { command: (p.patterns ?? []).join(" ") },
          });
        case "permission.replied":
          return hook("PermissionResult", { session_id: sid, tool_name: "permission" });
        case "question.asked":
          return hook("PreToolUse", { session_id: sid, tool_name: "ask_question", tool_input: { questions: p.questions ?? [] } });
        case "question.replied":
        case "question.rejected":
          return hook("PostToolUse", { session_id: sid, tool_name: "ask_question" });
      }
    },
  };
};
