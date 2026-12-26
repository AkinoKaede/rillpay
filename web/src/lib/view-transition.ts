import { flushSync } from "react-dom";

type ViewTransitionDocument = Document & {
  startViewTransition?: (update: () => void) => { finished: Promise<void> };
};

/**
 * Runs a DOM state update inside the View Transitions API when supported and
 * motion is enabled. Falls back to a direct synchronous update otherwise.
 */
export function transitionView(
  update: () => void,
  kind: "surface" | "page" = "surface",
) {
  const doc = document as ViewTransitionDocument;
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduced || !doc.startViewTransition) {
    update();
    return;
  }
  const root = document.documentElement;
  root.dataset.transition = kind;
  try {
    const transition = doc.startViewTransition(() => {
      flushSync(update);
    });
    void transition.finished.finally(() => {
      if (root.dataset.transition === kind) delete root.dataset.transition;
    });
  } catch {
    delete root.dataset.transition;
    update();
  }
}
