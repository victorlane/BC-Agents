import { ACCENT_AT, fullTime, staleMark, type LimitSegment } from "./limits";

export interface AntigravityUsage {
  groups: { name: string; buckets: { name: string; window: string; used_percent: number | null; reset_time: string | null }[] }[];
  updated_at: number;
  error: string | null;
}
export interface AntigravityLine {
  key: string;
  label: string;
  segments: LimitSegment[];
  title: string;
  message?: string;
}
export function antigravityLines(usage: AntigravityUsage, now: number): AntigravityLine[] {
  if (!usage.groups.length) {
    const message = usage.error || "Reading quota";
    return [{ key: "antigravity", label: "Antigravity", segments: [], title: message, message }];
  }
  const stale = !!usage.error || now - usage.updated_at > 600;
  return usage.groups.map((group) => {
    const family = group.name === "Gemini Models" ? "Gemini" : group.name === "Claude and GPT models" ? "Claude/GPT" : group.name;
    const updated = new Date(usage.updated_at * 1000).toLocaleTimeString();
    const title = ["Antigravity: showing quota used", `Updated ${updated}`];
    if (stale) title.push(usage.error || "Quota not updated yet");
    const segments: LimitSegment[] = group.buckets.map((bucket) => {
      const label = bucket.window === "weekly" ? "wk" : bucket.window === "5h" ? "5h" : bucket.name;
      const reset = bucket.reset_time ? Date.parse(bucket.reset_time) / 1000 : NaN;
      const expired = Number.isFinite(reset) && reset <= now;
      const resetsAt = Number.isFinite(reset) && !expired ? reset : undefined;
      const known = bucket.used_percent !== null;
      const used = Math.round(bucket.used_percent!), left = Math.round(100 - bucket.used_percent!);
      let detail = `${label}: ${known ? `${used}% used, ${left}% left` : "No data yet"}`;
      if (Number.isFinite(reset)) detail += `; resets ${fullTime(reset)}`;
      if (expired) detail += "; waiting for refresh";
      title.push(detail);
      if (expired || !known) return { label, value: expired ? "Pending" : "No data yet", resetsAt };
      return { label, value: `${Math.round(bucket.used_percent!)}%`, fill: bucket.used_percent!,
        hot: !stale && bucket.used_percent! >= ACCENT_AT, resetsAt };
    });
    return { key: `antigravity:${group.name}`, label: `Antigravity ${family}${stale ? staleMark() : ""}`, segments, title: title.join("\n") };
  });
}
