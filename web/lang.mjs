import { AsyncLocalStorage } from 'node:async_hooks';

// The language of the text people and agents read. The Rust wrapper sets BCA_UI_LANG to en or zh for the process it
// starts; unset keeps Chinese. A long-running service answers each request in its caller's language instead: the
// client sends it as LANGUAGE_FIELD on the request line, and the service runs that request inLanguage().
const fromEnv = process.env.BCA_UI_LANG === 'en';
const current = new AsyncLocalStorage();

/** The field a request line carries the caller's language in; the service removes it before anything else. */
export const LANGUAGE_FIELD = 'bcaLanguage';

/** Bytes the field adds to a request line (`,"bcaLanguage":"en"`), allowed on top of the request size limit so
 *  that a request that fit before still does. */
export const LANGUAGE_ALLOWANCE = Buffer.byteLength(`,"${LANGUAGE_FIELD}":"en"`);

/** Whether to speak English here: the request being served, else this process's own setting. */
export const english = () => current.getStore() ?? fromEnv;

export const tr = (zh, en) => (english() ? en : zh);

/** This process's language, as sent on a request line. */
export const callerLanguage = () => (english() ? 'en' : 'zh');

/** Runs fn in `language` ('en' or 'zh'); anything else keeps this process's own. */
export const inLanguage = (language, fn) =>
  current.run(language === 'en' ? true : language === 'zh' ? false : fromEnv, fn);
