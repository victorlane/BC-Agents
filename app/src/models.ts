/** The agents the new-agent popover offers, the models each CLI reports on this machine (models.rs probes them;
 *  the last answer is kept in localStorage so the popover has a list before this launch's probe returns), and the
 *  last model/effort chosen per agent. "" means the CLI's own default (nothing is passed). */
import { type CliReport, clisDetect, modelsList } from "./api";
import type { Mark } from "./vendoricons";
import { tr } from "./i18n";
import { readStoredJson, storedItem } from "./storedjson";

/** A built-in agent with its own mark, or the id of another one the report found (a plain agent from the table
 *  or the user's agents.json), drawn with the neutral mark (`markFor`). */
export type AgentKind = Mark | (string & {});

export interface AgentSpec {
  kind: AgentKind;
  name: string;
}

export const AGENTS: AgentSpec[] = [
  { kind: "claude", name: "Claude" },
  { kind: "codex", name: "Codex" },
  { kind: "codebuddy", name: "CodeBuddy" },
  { kind: "kimi", name: "Kimi" },
  { kind: "antigravity", name: "Antigravity" },
  { kind: "stepfun", name: "StepFun" },
  { kind: "qwen", name: "Qwen Code" },
  { kind: "opencode", name: "opencode" },
  { kind: "pi", name: "Pi" },
  { kind: "gemini", name: "Gemini CLI" },
  // Read when shown, so it follows the system language set after this module loads.
  { kind: "terminal", get name() { return tr("终端", "Terminal"); } },
];

/** The built-in list, with the agents only the report knows (extra plain agents, the user's own) before the
 *  terminal, in the report's order. */
export function agentList(report: CliReport | null): AgentSpec[] {
  const known = new Set(AGENTS.map((a) => a.kind));
  const more = (report?.agents ?? []).filter((a) => !known.has(a.kind)).map((a) => ({ kind: a.kind, name: a.name }));
  return [...AGENTS.filter((a) => a.kind !== "terminal"), ...more, ...AGENTS.filter((a) => a.kind === "terminal")];
}

export const specOf = (kind: string): AgentSpec | undefined => agentList(clis).find((a) => a.kind === kind);

/** What `clis_detect` found; null until the first answer, when every agent counts as installed (nothing hidden). */
let clis: CliReport | null = null;
const clisListeners = new Set<() => void>();

export function setClis(report: CliReport): void {
  clis = report;
  clisListeners.forEach((l) => l());
}
export function onClisChange(listener: () => void): () => void {
  clisListeners.add(listener);
  return () => clisListeners.delete(listener);
}
export const getClis = () => clis;

export async function refreshClis(): Promise<void> {
  setClis(await clisDetect());
}

/** The terminal is always there; a built-in agent the report does not list is not hidden. Any other agent the
 *  report does not list (an agents.json entry since removed or renamed) is gone: the app no longer starts it. */
export function isInstalled(report: CliReport | null, kind: string): boolean {
  if (kind === "terminal" || report === null) return true;
  const found = report.agents.find((a) => a.kind === kind);
  return found ? found.path !== null : AGENTS.some((a) => a.kind === kind);
}

/** A remembered choice (a pinned role's or a resident bot's agent) while it can still start; `null` when there is
 *  none or it is gone, so the caller asks again. Before the first report it is kept. */
export function usableKind(report: CliReport | null, saved: string | null): string | null {
  return saved && isInstalled(report, saved) ? saved : null;
}

/** Offered only when found: a missing one is not named under 未安装 (`Found::extra` in clis.rs). */
const isExtra = (report: CliReport | null, kind: string): boolean =>
  report?.agents.find((a) => a.kind === kind)?.extra === true;

/** The agents to offer (installed, in catalog order) and the ones to point at an install page; extra ones that
 *  are missing are left out of both. */
export function splitAgents(report: CliReport | null): { installed: AgentSpec[]; missing: AgentSpec[] } {
  const list = agentList(report);
  return {
    installed: list.filter((a) => isInstalled(report, a.kind)),
    missing: list.filter((a) => !isInstalled(report, a.kind) && !isExtra(report, a.kind)),
  };
}

/** `current` while it is installed, else the first installed agent (Claude, Codex, … order), else the terminal. */
export function defaultKind(report: CliReport | null, current: string): string {
  if (isInstalled(report, current)) return current;
  return agentList(report).find((a) => a.kind !== "terminal" && isInstalled(report, a.kind))?.kind ?? "terminal";
}

export const installUrl = (report: CliReport | null, kind: string): string | undefined =>
  report?.agents.find((a) => a.kind === kind)?.install_url;

/** Mirrors `ModelInfo` / `AgentModels` in app/src-tauri/src/models.rs. */
export interface ModelInfo {
  id: string;
  label: string;
  efforts: string[];
}
export interface AgentModels {
  kind: string;
  models: ModelInfo[];
  error: string | null;
}

const MODELS_KEY = "bca.models";

const isStrings = (v: unknown): v is string[] => Array.isArray(v) && v.every((s) => typeof s === "string");
const isModel = (m: unknown): m is ModelInfo =>
  typeof m === "object" && m !== null && typeof (m as ModelInfo).id === "string" && typeof (m as ModelInfo).label === "string" && isStrings((m as ModelInfo).efforts);
const isPick = (p: unknown): p is Pick =>
  typeof p === "object" && p !== null && typeof (p as Pick).model === "string" && typeof (p as Pick).effort === "string";

/** A saved record by agent kind, keeping only the entries of the right shape (see storedjson.ts). */
function storedRecord<T>(raw: string | null, valid: (v: unknown) => v is T): Record<string, T> {
  const v = readStoredJson(raw, (x): x is Record<string, unknown> => typeof x === "object" && x !== null && !Array.isArray(x), {});
  return Object.fromEntries(Object.entries(v).filter(([, e]) => valid(e))) as Record<string, T>;
}

/** The saved model lists; an entry that is not a list of models is dropped. */
export const parseModels = (raw: string | null): Record<string, ModelInfo[]> =>
  storedRecord(raw, (v): v is ModelInfo[] => Array.isArray(v) && v.every(isModel));

/** The saved picks; an entry that is not a model and effort is dropped. */
export const parsePicks = (raw: string | null): Record<string, Pick> => storedRecord(raw, isPick);

function loadModels(): Record<string, ModelInfo[]> {
  return parseModels(storedItem(MODELS_KEY));
}

let catalog = loadModels();

export const modelsOf = (kind: string): ModelInfo[] => catalog[kind] ?? [];

/** A probe that failed keeps the list from last time rather than emptying the picker. */
export function mergeCatalog(old: Record<string, ModelInfo[]>, fresh: readonly AgentModels[]): Record<string, ModelInfo[]> {
  const next = { ...old };
  for (const a of fresh) if (!a.error && a.models.length > 0) next[a.kind] = a.models;
  return next;
}

export async function refreshModels(): Promise<void> {
  catalog = mergeCatalog(catalog, await modelsList());
  localStorage.setItem(MODELS_KEY, JSON.stringify(catalog));
}

const EFFORT_LABELS = (): Record<string, string> => ({
  minimal: tr("最低", "Minimal"),
  low: tr("低", "Low"),
  medium: tr("中", "Medium"),
  high: tr("高", "High"),
  xhigh: tr("很高", "Extra High"),
  max: tr("最高", "Max"),
  ultra: tr("极限", "Ultra"),
});
export const effortLabel = (id: string): string => EFFORT_LABELS()[id] ?? id;

/** Levels on offer: the chosen model's, or with the default model every level any model takes, in order. */
export function effortsFor(models: readonly ModelInfo[], model: string): string[] {
  const chosen = models.find((m) => m.id === model);
  if (chosen) return chosen.efforts;
  const all: string[] = [];
  for (const m of models) for (const e of m.efforts) if (!all.includes(e)) all.push(e);
  return all;
}

export interface Pick {
  model: string;
  effort: string;
}

const PICKS_KEY = "bca.picks";

function loadPicks(): Record<string, Pick> {
  return parsePicks(storedItem(PICKS_KEY));
}

/** The pick still has to be on offer; with no list yet (first launch) it is kept as saved. */
export function validPick(models: readonly ModelInfo[], p: Pick | undefined): Pick {
  if (!p) return { model: "", effort: "" };
  if (models.length === 0) return p;
  const model = models.some((m) => m.id === p.model) ? p.model : "";
  const effort = effortsFor(models, model).includes(p.effort) ? p.effort : "";
  return { model, effort };
}

export const pickFor = (kind: string): Pick => kind === "terminal" ? { model: "", effort: "" } : validPick(modelsOf(kind), loadPicks()[kind]);

export function savePick(kind: string, pick: Pick): void {
  localStorage.setItem(PICKS_KEY, JSON.stringify({ ...loadPicks(), [kind]: validPick(modelsOf(kind), pick) }));
}

/** Arguments for the backend: empty means "the CLI's default", sent as null. */
export const pickArgs = (p: Pick) => ({ model: p.model || null, effort: p.effort || null });
