/** Plan limits for the sidebar footer (APP-SPEC-B3). The numbers come from `limits.rs`; this file decides what to say. */
import type { AntigravityUsage } from "./antigravity";

/** Mirrors `Window` / `VendorLimits` / `Limits` in app/src-tauri/src/limits.rs. */
export interface LimitWindow {
  used_percent: number;
  window_minutes: number;
  /** Unix seconds, or zero if the provider did not report a reset time. */
  resets_at: number;
}
export interface VendorLimits {
  windows: LimitWindow[];
  credits: string | null;
  /** Unix seconds: when the data was recorded. */
  updated_at: number;
  error?: string | null;
}
/** Mirrors `CodeBuddyUse` in limits.rs: charged turns as [Unix ms, credits], and the free model's quota. */
export interface CodeBuddyUse {
  spends: [number, number][];
  free: { used_percent: number; resets_at: number } | null;
}
/** Mirrors `Tokens` / `QwenUse` in qwen.rs: what Qwen's own transcripts recorded today and over the last seven days. */
export interface QwenTokens {
  calls: number;
  input: number;
  output: number;
  cached: number;
  total: number;
}
export interface QwenUse {
  today: QwenTokens;
  week: QwenTokens;
  /** Unix seconds of the newest record read; 0 when nothing was found. */
  updated_at: number;
}
export interface Limits {
  claude: VendorLimits | null;
  codex: VendorLimits | null;
  kimi: VendorLimits | null;
  codebuddy: CodeBuddyUse | null;
  antigravity: AntigravityUsage;
  qwen: QwenUse | null;
  /** The Bailian Token Plan behind Qwen, read through the installed `bl`. */
  qwen_quota: VendorLimits | null;
}
export type Vendor = "claude" | "codex" | "kimi" | "qwen";

/** A percentage at or above this is shown in the accent colour. Picked by hand; adjust after the user's feedback. */
export const ACCENT_AT = 90;

export interface LimitSegment {
  label: string;
  /** Shown after the label; drawn in the accent colour when `hot`. */
  value?: string;
  hot?: boolean;
  /** Set on a window's segment (0..100, 0 once reset). */
  fill?: number;
  /** Next reported reset in Unix seconds, while still ahead. */
  resetsAt?: number;
  /** Credits shown as a note instead of a usage bar. */
  credits?: true;
}
export interface LimitLine {
  vendor: Vendor;
  label: string;
  segments: LimitSegment[];
  /** Everything: each window's use, full reset times, when the data was recorded. */
  title: string;
  note: string;
  message?: string;
}

const VENDOR_NAMES: Record<Vendor, string> = { claude: "Claude", codex: "Codex", kimi: "Kimi", qwen: "Qwen" };
const WEEKDAYS_EN = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS_EN = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** Marks a line whose numbers are old; limitsbar.ts strips it off the name again. */
export const staleMark = () => " (stale)";

/** Claude and Kimi call the long window "7d", Codex "This week"; all have a 5-hour one. The Token Plan's month is 30 days,
 *  not a calendar month, so it is named by its length like the week. */
export function windowName(minutes: number, vendor: Vendor): string {
  if (minutes === 300) return "5h";
  if (minutes === 10080) return vendor === "codex" ? "This week" : "7d";
  if (minutes === 43200) return "30d";
  return `${minutes} min`;
}

export const isReset = (w: LimitWindow, now: number) => w.resets_at > 0 && w.resets_at <= now;
export const isHot = (w: LimitWindow) => w.used_percent >= ACCENT_AT;

const pad = (n: number) => String(n).padStart(2, "0");
const clock = (d: Date) => `${pad(d.getHours())}:${pad(d.getMinutes())}`;

/** "13:11" today, otherwise "11/9 13:11", using the local date and time. */
export function resetText(resetsAt: number, now: number): string {
  const at = new Date(resetsAt * 1000);
  const today = new Date(now * 1000);
  return at.toDateString() === today.toDateString() ? clock(at) : `${at.getMonth() + 1}/${at.getDate()} ${clock(at)}`;
}

/** Whole days and hours left, like any countdown: 6 days 6 hours is "6d6h", never "7d" (Eddie 11-22). Only the
 *  last minute rounds up, so an upcoming reset never reads "0m". */
export function resetCountdown(resetsAt: number, now: number): string {
  const left = resetsAt - now;
  if (left >= 86400) {
    const hours = Math.floor((left % 86400) / 3600);
    return `${Math.floor(left / 86400)}d${hours ? `${hours}h` : ""}`;
  }
  if (left >= 3600) return `${Math.floor(left / 3600)}h`;
  return `${Math.max(1, Math.floor(left / 60))}m`;
}

export const fullTime = (secs: number) => {
  const d = new Date(secs * 1000);
  return `${WEEKDAYS_EN[d.getDay()]}, ${MONTHS_EN[d.getMonth()]} ${d.getDate()} ${clock(d)}`;
};

/** Whole credits: "29855.1005840000" -> "29,855". Null when the balance is not a number. */
export function creditsText(balance: string): string | null {
  const n = Number(balance);
  return Number.isFinite(n) ? Math.round(n).toLocaleString("en-US") : null;
}

/** Past reset times need a new reading; elapsed time alone does not prove quota has recovered. */
export function limitLine(vendor: Vendor, data: VendorLimits, now: number): LimitLine {
  const segments: LimitSegment[] = [];
  const details: string[] = [];
  for (const w of data.windows) {
    const name = windowName(w.window_minutes, vendor);
    if (isReset(w, now)) {
      segments.push({ label: name, value: "Pending", fill: 0 });
      details.push(`${name}: reset time has passed, waiting for new quota (${fullTime(w.resets_at)})`);
    } else {
      segments.push({
        label: name,
        value: `${Math.round(w.used_percent)}%`,
        hot: isHot(w),
        fill: Math.max(0, Math.min(100, w.used_percent)),
        resetsAt: w.resets_at || undefined,
      });
      const reset = w.resets_at ? `resets ${fullTime(w.resets_at)}` : "no reset time yet";
      details.push(`${name}: ${Math.round(w.used_percent)}% used, ${reset}`);
    }
  }
  const credits = data.credits === null ? null : creditsText(data.credits);
  if (credits !== null) {
    segments.push({ label: "credits", value: credits, credits: true });
    details.push(`credits balance ${credits}`);
  }
  if (data.updated_at > 0) details.push(`recorded at ${resetText(data.updated_at, now)}`);
  const stale = !!data.error || now - data.updated_at > 600 || data.windows.some((w) => isReset(w, now));
  const note = [data.updated_at > 0 ? `data as of ${fullTime(data.updated_at)}`
    : "no quota data yet", data.error].filter(Boolean).join("; ");
  details.push(note);
  return { vendor, label: `${VENDOR_NAMES[vendor]}${stale && data.windows.length ? staleMark() : ""}`,
    segments, title: details.join("\n"), note, message: data.windows.length ? undefined : "No data yet" };
}

/** CodeBuddy's rows: the free model's quota while it has not reset, then the credits spent since local midnight.
 *  Nothing when there is neither. */
export function codebuddySegments(use: CodeBuddyUse, now: number): LimitSegment[] {
  const segments: LimitSegment[] = [];
  const free = use.free;
  if (free && free.resets_at > now) {
    segments.push({ label: "Free", value: `${Math.round(free.used_percent)}%`, hot: free.used_percent >= ACCENT_AT,
      fill: Math.max(0, Math.min(100, free.used_percent)), resetsAt: free.resets_at });
  }
  const midnight = new Date(now * 1000);
  midnight.setHours(0, 0, 0, 0);
  const spent = use.spends.filter(([at]) => at >= midnight.getTime()).reduce((sum, [, credit]) => sum + credit, 0);
  if (spent > 0) {
    const amount = spent.toLocaleString("en-US", { maximumFractionDigits: 1 });
    segments.push({ label: "Today", value: `${amount} credits`, credits: true });
  }
  return segments;
}

/** The lines to show: a vendor without data has none. */
export function limitLines(limits: Limits, now: number): LimitLine[] {
  const lines: LimitLine[] = [];
  if (limits.claude) lines.push(limitLine("claude", limits.claude, now));
  if (limits.codex) lines.push(limitLine("codex", limits.codex, now));
  if (limits.kimi) lines.push(limitLine("kimi", limits.kimi, now));
  if (limits.qwen_quota) {
    const line = limitLine("qwen", limits.qwen_quota, now);
    // The plan's percentage is what runs out; the tokens Qwen's own transcripts recorded are the detail behind it.
    const today = limits.qwen?.today;
    if (today && today.total > 0) {
      const total = today.total.toLocaleString("en-US");
      line.title += `\nToday ${total} tokens (${today.calls} ${today.calls === 1 ? "call" : "calls"})`;
    }
    lines.push(line);
  }
  return lines;
}

/** A row of the usage panel: `vendor` is the agent kind whose CLI it belongs to (`AGENTS` in models.ts), `empty` when
 *  it has no numbers to show. */
export interface PanelItem {
  vendor: string;
  empty?: boolean;
}

/** What the panel lists: only vendors whose CLI is installed, the active conversation's vendor first (the rest keep
 *  their order), and those with numbers apart from those without, which stay folded away until asked for. The folded
 *  line turns through those with numbers; while none has any yet it shows the first one without, not a blank line. */
export function arrangePanel<T extends PanelItem>(items: readonly T[], installed: (kind: string) => boolean,
  active: string | null): { full: T[]; empty: T[]; turning: T[] } {
  const kept = items.filter((item) => installed(item.vendor));
  const ordered = [...kept.filter((item) => item.vendor === active), ...kept.filter((item) => item.vendor !== active)];
  const full = ordered.filter((item) => !item.empty);
  const empty = ordered.filter((item) => item.empty);
  return { full, empty, turning: full.length ? full : empty.slice(0, 1) };
}
