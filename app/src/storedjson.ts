/**
 * Values the app saved in localStorage are read back at startup. A value from an older build, cut short, or edited by
 * hand must not stop the window from opening: whatever does not parse, or does not have the expected shape, reads as
 * the default instead.
 */
/** A saved value, or null when there is none or storage cannot be read (missing outside the window, as in tests,
 *  or refused with a SecurityError): a startup read falls back to its default either way. */
export function storedItem(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function readStoredJson<T>(raw: string | null, valid: (value: unknown) => value is T, fallback: T): T {
  if (raw === null) return fallback;
  try {
    const value: unknown = JSON.parse(raw);
    return valid(value) ? value : fallback;
  } catch {
    return fallback;
  }
}

/** The roles hidden from My Bots: the saved list's known names, anything else dropped. */
export function parseHiddenRoles<R extends string>(raw: string | null, roles: readonly R[]): Set<R> {
  const list = readStoredJson(raw, Array.isArray, []);
  return new Set(list.filter((r): r is R => roles.includes(r as R)));
}
