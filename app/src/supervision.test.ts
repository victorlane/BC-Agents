import { describe, expect, it } from "vitest";
import { progressSummary } from "./supervision";
import type { AgentView } from "./format";
const agent = (changes: Partial<AgentView> = {}): AgentView => ({
  name: "codex-task", kind: "codex", cwd: "/work", dir_name: "work", branch: null,
  title: "Task", status: "running", status_since: 1, last_message: null, exited: false, ...changes,
});
const progress = { run_id: "run", batch: "batch1", completed: 1, target: 3, last_progress_at: 10,
  deadline: "2030-01-01T12:00:00Z", phase: "stalled" as const, error: null };
describe("receipt progress on existing tasks", () => {
  it("does not turn a running badge or assistant reply into a completed outcome", () => {
    expect(progressSummary([agent({ last_message: "all done" })])).toBeNull();
  });
  it("keeps the actual shortfall visible while the agent is running", () => {
    expect(progressSummary([agent({ progress })])).toMatchObject({ text: "This round 1/3, needs adjustment", attention: true });
  });
  it("shows missing evidence rather than a healthy zero", () => {
    expect(progressSummary([agent({ progress: { ...progress, completed: null, phase: "invalid", error: "receipt changed" } })])).toMatchObject({ text: "Results unverified", attention: true });
  });
  it("does not sum separate agents' batch targets", () => {
    const summary = progressSummary([agent({ progress }), agent({ name: "second", progress: { ...progress, phase: "met", completed: 3 } })]);
    expect(summary?.text).toBe("2 supervised, 1 need adjustment");
  });
  it("distinguishes cutoff from meeting a target", () => {
    expect(progressSummary([agent({ progress: { ...progress, phase: "stopped" } })])?.text).toBe("This round 1/3, supervision ended");
  });
  it("does not present the observation start as an actual new outcome", () => {
    const summary = progressSummary([agent({ progress: { ...progress, completed: 0, last_progress_at: 0 } })]);
    expect(summary?.detail).toContain("No new results yet");
    expect(summary?.detail).not.toContain("Last new result");
  });
  it("labels review coverage and keeps cached tokens inside the input figure", () => {
    const review = { recorded_judgments: 3, reported_judgments: 2, input_tokens: 1200,
      cached_input_tokens: 400, output_tokens: 0 };
    const summary = progressSummary([agent({ progress: { ...progress, review } })]);
    expect(summary?.text).toBe("This round 1/3, needs adjustment");
    expect(summary?.detail).toContain("3 supervision checks, 2 reported usage");
    expect(summary?.detail).toContain("Input 1,200, Cached input 400, Output 0");
    const missing = progressSummary([agent({ progress: { ...progress, review: {
      recorded_judgments: 1, reported_judgments: 0, input_tokens: null, cached_input_tokens: null, output_tokens: null,
    } } })]);
    expect(missing?.detail).toContain("usage not reported yet");
    expect(missing?.detail).not.toContain("Input 0");
  });
  it("links the counted receipt to its own conversation and drops it when evidence is invalid", () => {
    const sha256 = "ab".repeat(32);
    const r1 = { id: "result", evidence: "/work/first file.json", sha256 };
    const r2 = { id: "result", evidence: "/work/second file.json", sha256 };
    const summary = progressSummary([agent({ progress: { ...progress, receipt: r1 } }),
      agent({ name: "other", progress: { ...progress, receipt: r2 } })]);
    expect(summary?.receipts).toEqual([{ agent: "codex-task", id: r1.id, path: r1.evidence }, { agent: "other", id: r2.id, path: r2.evidence }]);
    expect(summary?.detail).toContain(`SHA256 ${sha256}`);
    const invalid = progressSummary([agent({ progress: { ...progress, completed: null, phase: "invalid", receipt: r1 } })]);
    expect(invalid?.receipts).toEqual([]);
    expect(invalid?.detail).not.toContain(r1.evidence);
  });
  it("uses run-wide unique outcomes for the per-outcome review tokens only with complete input and output measurement", () => {
    const review = { recorded_judgments: 2, reported_judgments: 2, input_tokens: 100, cached_input_tokens: 40, output_tokens: 20 };
    const current = { ...progress, completed: 0, verified_total: 2, review };
    const detail = (p: NonNullable<AgentView["progress"]>) => progressSummary([agent({ progress: p })])?.detail;
    expect(detail(current)).toContain("This supervision verified 2 results, about 60 supervision tokens each");
    expect(detail({ ...current, review: { ...review, input_tokens: 0, output_tokens: 0, cached_input_tokens: null } })).toContain("about 0 supervision tokens each");
    for (const p of [{ ...current, verified_total: undefined }, { ...current, verified_total: 0 },
      { ...current, phase: "invalid" as const, completed: null },
      { ...current, review: { ...review, reported_judgments: 1 } }, { ...current, review: { ...review, output_tokens: null } }]) {
      expect(detail(p)).not.toContain("tokens each");
    }
  });
});
