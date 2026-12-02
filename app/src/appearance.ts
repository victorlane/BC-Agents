import { keys } from "./keys";
import { present } from "./newpopover";
import { tr } from "./i18n";
import { appRelaunch, languageSet } from "./api";
import { LANGUAGE_CHOICES, chooseLanguage, getLanguage, languageName, onLanguageChange, restartHint, restartPending } from "./language";
import { reportError } from "./store";
import { SIDEBAR_RANGE, SIDEBAR_WIDTH_RANGE, TERMINAL_RANGE, getFontSizes, onFontSizesChange, setFontSizes, type FontSizes } from "./fontsize";
import { PRESETS, type Theme, getTheme, resetTheme, sameTheme, setTheme } from "./theme";

const FIELDS = (): { key: keyof Theme; name: string }[] => [
  { key: "bg", name: tr("背景", "Background") },
  { key: "text", name: tr("文字", "Text") },
  { key: "accent", name: tr("强调色", "Accent") },
];

/** BC Agents 菜单「外观…」: four presets, the three colors everything else is mixed from, then text sizes. Changes apply
 *  live. Last the language (language.ts), which applies when BC Agents restarts; the panel offers the restart. */
export function showAppearancePopover(anchor: HTMLElement): void {
  const pop = document.createElement("div");
  pop.className = "popup theme-pop";

  const label = (text: string) => Object.assign(document.createElement("div"), { className: "pop-label", textContent: text });
  const presets = document.createElement("div");
  presets.className = "theme-presets";
  const presetButtons = PRESETS.map((p) => {
    const b = document.createElement("button");
    b.className = "theme-preset";
    const chip = document.createElement("span");
    chip.className = "theme-chip";
    chip.style.background = p.theme.bg;
    chip.style.setProperty("--chip-accent", p.theme.accent);
    b.append(chip, p.name);
    b.addEventListener("click", () => {
      setTheme(p.theme);
      paint();
    });
    presets.append(b);
    return [p.theme, b] as const;
  });

  const inputs = FIELDS().map(({ key, name }) => {
    const row = document.createElement("label");
    row.className = "theme-color";
    const input = document.createElement("input");
    input.type = "color";
    input.addEventListener("input", () => {
      setTheme({ ...getTheme(), [key]: input.value });
      paint();
    });
    row.append(name, input);
    return [key, input, row] as const;
  });

  // − value +, for the terminals (points), the sidebar's text (percent) and its width (pixels).
  const sizeRow = (name: string, key: keyof FontSizes, range: { min: number; max: number; step: number }, unit: string) => {
    const row = document.createElement("div");
    row.className = "theme-color font-size-row";
    const value = document.createElement("span");
    value.className = "font-size-value";
    const step = (sign: -1 | 1, text: string, label: string) => {
      const b = document.createElement("button");
      b.className = "btn font-size-step";
      b.textContent = text;
      b.setAttribute("aria-label", tr(`${name}${label}`, `${label} ${name}`));
      b.addEventListener("click", () => {
        setFontSizes({ [key]: getFontSizes()[key] + sign * range.step });
        paint();
      });
      return b;
    };
    const smaller = step(-1, "−", tr("缩小", "Smaller"));
    const bigger = step(1, "+", tr("放大", "Larger"));
    const controls = document.createElement("span");
    controls.className = "font-size-controls";
    controls.append(smaller, value, bigger);
    row.append(name, controls);
    const update = () => {
      const v = getFontSizes()[key];
      value.textContent = `${v}${unit}`;
      smaller.disabled = v <= range.min;
      bigger.disabled = v >= range.max;
    };
    return { row, update };
  };
  const sizes = [sizeRow(tr("终端", "Terminal"), "terminal", TERMINAL_RANGE, ""), sizeRow(tr("侧栏", "Sidebar"), "sidebar", SIDEBAR_RANGE, "%"), sizeRow(tr("侧栏宽度", "Sidebar Width"), "sidebarWidth", SIDEBAR_WIDTH_RANGE, "px")];

  const foot = document.createElement("div");
  foot.className = "pop-foot";
  const reset = document.createElement("button");
  reset.className = "btn";
  reset.textContent = tr("恢复默认", "Restore Defaults");
  reset.addEventListener("click", () => {
    resetTheme();
    paint();
  });
  foot.append(reset);

  // Follow the Mac / English / 中文, as BC Agents → Language in the menu bar.
  const languages = document.createElement("div");
  languages.className = "seg language-seg";
  const languageButtons = LANGUAGE_CHOICES.map((choice) => {
    const b = document.createElement("button");
    b.className = "seg-btn";
    b.textContent = languageName(choice);
    b.addEventListener("click", () => void chooseLanguage(choice, languageSet).catch(reportError));
    languages.append(b);
    return [choice, b] as const;
  });
  const restart = document.createElement("div");
  restart.className = "language-restart";
  const hint = Object.assign(document.createElement("p"), { className: "update-hint", textContent: restartHint() });
  const restartNow = document.createElement("button");
  restartNow.className = "btn";
  restartNow.textContent = tr("现在重启", "Restart Now");
  restartNow.addEventListener("click", () => void appRelaunch().catch(reportError));
  restart.append(hint, restartNow);
  const paintLanguage = () => {
    languageButtons.forEach(([choice, b]) => b.setAttribute("aria-pressed", String(choice === getLanguage())));
    restart.hidden = !restartPending();
  };
  // A choice from the menu bar while this is open moves the mark here too. Ends with the popover.
  const stopLanguage = onLanguageChange(() => {
    if (!pop.isConnected) return stopLanguage();
    paintLanguage();
  });

  const paint = () => {
    const t = getTheme();
    presetButtons.forEach(([theme, b]) => b.setAttribute("aria-pressed", String(sameTheme(theme, t))));
    inputs.forEach(([key, input]) => {
      if (input.value !== t[key]) input.value = t[key];
    });
    sizes.forEach((size) => size.update());
    paintLanguage();
  };
  paint();
  // ⌥⌘= / ⌥⌘- and ⌘= / ⌘- change sizes while this is open; its rows follow. Ends with the popover.
  const stop = onFontSizesChange(() => {
    if (!pop.isConnected) return stop();
    sizes.forEach((size) => size.update());
  });

  pop.append(
    label(tr("配色", "Colors")),
    presets,
    label(tr("自定义", "Custom")),
    ...inputs.map(([, , row]) => row),
    label(keys(tr("字号（终端 ⌘= ⌘- ⌘0，侧栏 ⌥⌘= ⌥⌘- ⌥⌘0）", "Text Size (terminal ⌘= ⌘- ⌘0, sidebar ⌥⌘= ⌥⌘- ⌥⌘0)"))),
    ...sizes.map((size) => size.row),
    label(tr("语言", "Language")),
    languages,
    restart,
    foot,
  );
  // The system color picker takes focus from the window; that must not close the popover.
  present(anchor, "appearance", pop, { suspended: true });
}

