const params = new URLSearchParams(location.search);
export const embeddedPayment =
  location.pathname.startsWith("/pay/") &&
  (window.parent !== window || params.has("embed"));
export const embedded =
  embeddedPayment || location.pathname === "/widget/deposit";

export function notifyApplication(message: unknown) {
  const origin = params.get("parentOrigin");
  if (
    !embeddedPayment ||
    window.parent === window ||
    !origin ||
    !URL.canParse(origin)
  )
    return;
  const parent = new URL(origin);
  if (parent.origin === origin && ["https:", "http:"].includes(parent.protocol))
    window.parent.postMessage(message, origin);
}

export function observeFrame(root: HTMLElement) {
  if (!embedded || window.parent === window) return;
  let sentReady = false;
  function measure() {
    const ready = root.childElementCount > 0 && !root.querySelector(".splash");
    if (!ready) return;
    const height = Math.ceil(
      Math.max(root.getBoundingClientRect().height, root.scrollHeight),
    );
    window.parent.postMessage(
      { type: "rillpay.resize", height, ready: true },
      "*",
    );
    sentReady = true;
  }
  const observer = new ResizeObserver(measure);
  observer.observe(root);
  const mutations = new MutationObserver(() => {
    if (!sentReady) measure();
  });
  mutations.observe(root, { childList: true, subtree: true });
}
