/** Shortcut labels for this platform. Labels are written the macOS way (⌘K, ⇧⌘T, ⌥⌘=). On Windows the app's
 *  shortcuts are Ctrl+Shift+key, plus Alt when the Mac one has Shift or Option (main.rs `menu_accel`), so the
 *  labels are rewritten to match. */
export const WINDOWS = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

export function keys(text: string, windows = WINDOWS): string {
  if (!windows) return text;
  return text.replace(/([⇧⌥]*)⌘(\S)/g, (_all, mods: string, key: string) =>
    `Ctrl+${mods ? "Alt+" : ""}Shift+${key.toUpperCase()}`);
}
