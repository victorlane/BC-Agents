import type { LanguageChoice } from "./api";
import { isChinese, tr } from "./i18n";

/** BC Agents → Language and the Appearance panel: Follow the Mac, English or 中文, stored once in the app's home
 *  (`bca::lang` holds the precedence). The window, its menu bar and its notifications take a new language when
 *  BC Agents restarts: the page's text is drawn in many places and kept, so it is not redrawn in place. The CLI and new
 *  conversations follow the choice at once. */

/** The native menu's items (app/src-tauri/src/language.rs `ITEMS`). */
export const LANGUAGE_MENU: Record<string, LanguageChoice> = {
  "language-system": "system",
  "language-en": "en",
  "language-zh": "zh",
};

export const LANGUAGE_CHOICES: LanguageChoice[] = ["system", "en", "zh"];

/** A language's own name stays the same in either language, as macOS writes them. */
export const languageName = (choice: LanguageChoice): string =>
  choice === "system" ? tr("跟随 Mac", "Follow the Mac") : choice === "en" ? "English" : "中文";

let current: LanguageChoice = "system";
/** The window's language after a restart, once a choice was made here. */
let nextChinese: boolean | null = null;
const listeners = new Set<() => void>();

export function initLanguage(choice: LanguageChoice): void {
  current = choice;
}

export const getLanguage = (): LanguageChoice => current;

/** Whether the chosen language differs from the one the window is drawn in. */
export const restartPending = (): boolean => nextChinese !== null && nextChinese !== isChinese();

/** Called after every choice; returns the unsubscribe. */
export function onLanguageChange(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Stores `choice` through `save` (the backend answers whether the window will then be Chinese) and tells whether a
 *  restart is needed to see it. */
export async function chooseLanguage(choice: LanguageChoice, save: (choice: LanguageChoice) => Promise<boolean>): Promise<boolean> {
  nextChinese = await save(choice);
  current = choice;
  listeners.forEach((listener) => listener());
  return restartPending();
}

/** BC Agents → Language: stores the choice whatever is in front; `restart` runs when the window needs a restart to show
 *  it, `failed` gets a failed save (the old choice stays, and the backend puts the menu's checkmark back). Whether
 *  `payload` was a Language item. */
export function handleLanguageMenu(
  payload: string,
  save: (choice: LanguageChoice) => Promise<boolean>,
  restart: () => void,
  failed: (error: unknown) => void = () => {},
): boolean {
  if (!Object.hasOwn(LANGUAGE_MENU, payload)) return false;
  void chooseLanguage(LANGUAGE_MENU[payload], save).then((needed) => { if (needed) restart(); }, failed);
  return true;
}

/** What the panel says while a restart is pending. */
export const restartHint = (): string =>
  tr("新语言在 BC Agents 重启后用于窗口、菜单和通知；Agent 对话在 tmux 里继续运行，重启后照常接上。命令行和新开的对话已经用上了。",
    "The window, menus and notifications switch when BC Agents restarts; agent conversations keep running in tmux and reconnect after it. The CLI and new conversations already use it.");
