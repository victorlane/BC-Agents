import { DEFAULT_SIZES, previewSidebarWidth, setFontSizes } from "./fontsize";

/** The width a drag that started at `startX` on a sidebar `startWidth` wide gives at `x`, in range. */
export const draggedWidth = (startWidth: number, startX: number, x: number): number =>
  previewSidebarWidth(startWidth + x - startX);

/**
 * A handle on the sidebar's right edge: drag it to make the sidebar wider or narrower (shown live, saved when the
 * drag ends, like Appearance…'s width), double-click it for the default width.
 */
export function bindSidebarResize(sidebar: HTMLElement): void {
  const handle = document.createElement("div");
  handle.className = "sidebar-resizer";
  handle.setAttribute("role", "separator");
  handle.setAttribute("aria-orientation", "vertical");
  handle.title = "Drag to resize the sidebar; double-click for the default width";
  sidebar.append(handle);

  handle.addEventListener("pointerdown", (down) => {
    if (down.button !== 0) return;
    down.preventDefault();
    const startWidth = sidebar.getBoundingClientRect().width;
    let width = startWidth;
    // A click without a drag saves nothing: the shown width may be capped below the saved one (style.css).
    let dragged = false;
    handle.setPointerCapture(down.pointerId);
    document.body.classList.add("sidebar-resizing");
    const move = (e: PointerEvent) => {
      if (e.clientX === down.clientX && !dragged) return;
      dragged = true;
      width = draggedWidth(startWidth, down.clientX, e.clientX);
    };
    const end = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", end);
      handle.removeEventListener("pointercancel", end);
      document.body.classList.remove("sidebar-resizing");
      if (!dragged) return;
      setFontSizes({ sidebarWidth: width });
      window.dispatchEvent(new Event("resize"));
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", end);
    handle.addEventListener("pointercancel", end);
  });
  handle.addEventListener("dblclick", () => {
    setFontSizes({ sidebarWidth: DEFAULT_SIZES.sidebarWidth });
    window.dispatchEvent(new Event("resize"));
  });
}
