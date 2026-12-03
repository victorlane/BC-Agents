import { type AgentView, type ReviewUsage, agentLabel } from "./format";

const checks = (n: number) => `${n} supervision ${n === 1 ? "check" : "checks"}`;

interface ReceiptLink { agent: string; id: string; path: string }
export interface ProgressSummary { text: string; detail: string; attention: boolean; receipts: ReceiptLink[] }

function reviewDetail(review: ReviewUsage, verifiedTotal?: number | null): string {
  if (!review.reported_judgments) return `${checks(review.recorded_judgments)}, usage not reported yet`;
  const meters = [
    ["Input", review.input_tokens], ["Cached input", review.cached_input_tokens], ["Output", review.output_tokens],
  ] as const;
  const tokens = meters.flatMap(([label, value]) => value === null ? [] : [`${label} ${value.toLocaleString("en-US")}`]);
  const coverage = `${checks(review.recorded_judgments)}, ${review.reported_judgments} reported usage`;
  const lines = [coverage];
  if (tokens.length) lines.push(`Reported tokens (${tokens.join(", ")})`);
  if (verifiedTotal && verifiedTotal > 0 && review.reported_judgments === review.recorded_judgments
      && review.input_tokens !== null && review.output_tokens !== null) {
    const total = review.input_tokens + review.output_tokens;
    if (Number.isSafeInteger(total) && Number.isSafeInteger(verifiedTotal)) {
      const average = (total / verifiedTotal).toLocaleString("en-US", { maximumSignificantDigits: 3 });
      lines.push(`This supervision verified ${verifiedTotal} ${verifiedTotal === 1 ? "result" : "results"}, about ${average} supervision tokens each`);
    }
  }
  return lines.join("\n");
}

/** Counts are supplied with project receipts by the controller, never inferred from a running badge. */
export function progressSummary(agents: readonly AgentView[]): ProgressSummary | null {
  const items = agents.flatMap((agent): ProgressSummary[] => {
    const progress = agent.progress;
    if (agent.progress_error) return [{ text: "Results log needs checking", detail: `${agentLabel(agent)}\n${agent.progress_error}`, attention: true, receipts: [] }];
    if (!progress) return [];
    const attention = progress.phase === "stalled" || progress.phase === "invalid" || progress.error !== null;
    const count = progress.completed === null ? "Results unverified"
      : `This round ${progress.completed}/${progress.target}`;
    const text = progress.phase === "stopped" ? `${count}, supervision ended`
      : progress.phase === "stalled" ? `${count}, needs adjustment` : count;
    const lastAt = new Date(progress.last_progress_at * 1000).toLocaleString();
    const last = progress.last_progress_at > 0 ? `Last new result: ${lastAt}` : "No new results yet";
    const receipt = progress.completed && !progress.error && progress.phase !== "invalid" ? progress.receipt : null;
    const proof = receipt ? `Counted result ${receipt.id}\n${receipt.evidence}\nSHA256 ${receipt.sha256}` : null;
    const total = progress.completed !== null && !progress.error && progress.phase !== "invalid" ? progress.verified_total : null;
    const detail = [agentLabel(agent), progress.batch, last, progress.error, progress.review && reviewDetail(progress.review, total), proof]
      .filter(Boolean).join("\n");
    const receipts = receipt ? [{ agent: agent.name, id: receipt.id, path: receipt.evidence }] : [];
    return [{ text, detail, attention, receipts }];
  });
  if (!items.length) return null;
  if (items.length === 1) return items[0];
  const waiting = items.filter((item) => item.attention).length;
  return { text: `${items.length} supervised${waiting ? `, ${waiting} need adjustment` : ""}`, detail: items.map((item) => `${item.text}\n${item.detail}`).join("\n\n"),
    attention: waiting > 0, receipts: items.flatMap(item => item.receipts) };
}
