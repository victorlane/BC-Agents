/** The page's language, as the menu bar's (`ui_chinese` in app/src-tauri/src/main.rs): the one chosen in
 *  BC Agents → Language, else the Mac's (Chinese on a Chinese Mac, English otherwise); fixed for the launch (language.ts). Every Chinese text the page shows goes through `tr` (i18n.test.ts checks).
 *  The answer arrives early in `main()`, so text is picked when it is drawn, never at module load. Chinese until the
 *  backend answers, and in tests. */
let chinese = true;

export function setChinese(value: boolean): void {
  chinese = value;
}

export const isChinese = (): boolean => chinese;

export const tr = (zh: string, en: string): string => (chinese ? zh : en);
