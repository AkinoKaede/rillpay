// Built into /rillpay.js as a classic script for third-party host pages.

export type RillPayTheme = "light" | "dark" | "system" | "auto";

export interface PaymentStatus {
  id: string;
  order_id: string | null;
  status: string;
  amount: string;
  paid: string;
  currency: string;
}

export interface PaymentMountOptions {
  url: string;
  lang?: string;
  theme?: RillPayTheme;
  onStatus?: (payment: PaymentStatus) => void;
  onError?: (error: Error) => void;
  onReady?: () => void;
}

export interface PaymentHandle {
  destroy(): void;
  setTheme(theme: RillPayTheme): void;
}

export interface DepositSession {
  url: string;
  expires_at: string;
}

export interface DepositMountOptions {
  createSession: () => Promise<DepositSession>;
  lang?: string;
  appearance?: "card" | "inline";
  theme?: RillPayTheme;
  onError?: (error: Error) => void;
  onReady?: () => void;
}

export interface DepositHandle {
  destroy(): void;
  refresh(): Promise<void>;
  setTheme(theme: RillPayTheme): void;
}

export interface RillPaySdk {
  mountPayment(
    container: HTMLElement,
    options: PaymentMountOptions,
  ): PaymentHandle;
  mountDeposit(
    container: HTMLElement,
    options: DepositMountOptions,
  ): DepositHandle;
}

declare global {
  interface Window {
    RillPay?: RillPaySdk;
  }
}

type FrameMessage = Record<string, unknown>;

const gateway =
  document.currentScript instanceof HTMLScriptElement
    ? new URL(document.currentScript.src).origin
    : location.origin;

function isRecord(value: unknown): value is FrameMessage {
  return typeof value === "object" && value !== null;
}

function errorStatus(error: unknown): number | undefined {
  if (!isRecord(error)) return undefined;
  return typeof error.status === "number" ? error.status : undefined;
}

function normalizeTheme(theme: unknown): RillPayTheme | undefined {
  return theme === "light" ||
    theme === "dark" ||
    theme === "system" ||
    theme === "auto"
    ? theme
    : undefined;
}

function resolveColorScheme(theme: RillPayTheme | undefined): "light" | "dark" {
  if (theme === "dark") return "dark";
  if (theme === "system" || theme === "auto") {
    return matchMedia("(prefers-color-scheme: dark)").matches
      ? "dark"
      : "light";
  }
  return "light";
}

// Styled in place because the host page may not allow added style sheets.
function createLoader(title: string): HTMLDivElement {
  const loader = document.createElement("div");
  loader.style.cssText =
    "position:absolute;inset:0;display:grid;place-content:center;pointer-events:none";
  const track = document.createElement("div");
  track.setAttribute("role", "progressbar");
  track.setAttribute("aria-label", title);
  track.style.cssText =
    "width:144px;height:4px;overflow:hidden;border-radius:4px;background:rgb(115 115 115 / 25%)";
  const bar = document.createElement("div");
  bar.style.cssText =
    "width:36px;height:100%;border-radius:inherit;background:#737373";
  track.append(bar);
  loader.append(track);
  loader.animate([{ opacity: 0 }, { opacity: 1 }], {
    duration: 200,
    delay: 150,
    fill: "both",
  });
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    bar.style.width = "100%";
    bar.style.opacity = "0.5";
  } else {
    bar.animate([{ transform: "none" }, { transform: "translateX(108px)" }], {
      duration: 800,
      easing: "ease-in-out",
      direction: "alternate",
      iterations: Infinity,
    });
  }
  return loader;
}

function createFrame(
  title: string,
  initialTheme: RillPayTheme | undefined,
  onMessage: (message: FrameMessage) => void,
  onReady?: () => void,
) {
  const host = document.createElement("div");
  host.style.cssText = "position:relative;width:100%;min-height:240px";
  const loader = createLoader(title);
  host.append(loader);
  const frame = document.createElement("iframe");
  frame.title = title;
  frame.allow = "clipboard-write";
  frame.referrerPolicy = "no-referrer";
  frame.style.cssText =
    "display:block;width:100%;height:240px;border:0;background:transparent;visibility:hidden";

  let theme = initialTheme;
  let acknowledged = false;
  let notifiedReady = false;
  const media = matchMedia("(prefers-color-scheme: dark)");

  function syncColorScheme(next: RillPayTheme | undefined) {
    theme = next;
    // Match the embedded document's color-scheme so browsers keep the iframe backdrop transparent.
    frame.style.colorScheme = resolveColorScheme(theme);
  }

  function onSystemThemeChange() {
    if (theme === "system" || theme === "auto") {
      frame.style.colorScheme = resolveColorScheme(theme);
    }
  }

  function reveal() {
    loader.remove();
    host.style.minHeight = "";
    frame.style.visibility = "";
  }

  function markReady() {
    reveal();
    if (notifiedReady) return;
    notifiedReady = true;
    onReady?.();
  }

  syncColorScheme(initialTheme);
  media.addEventListener("change", onSystemThemeChange);

  // Reveal non-RillPay error pages whose load completes without posting any frame message.
  frame.addEventListener("load", () => {
    setTimeout(() => {
      if (!acknowledged) markReady();
    }, 0);
  });

  function receive(event: MessageEvent<unknown>) {
    if (event.origin !== gateway || event.source !== frame.contentWindow)
      return;
    acknowledged = true;
    if (!isRecord(event.data)) return;
    if (event.data.type === "rillpay.resize") {
      const height = event.data.height;
      if (typeof height === "number" && Number.isFinite(height)) {
        if (height > 0) {
          frame.style.height = `${Math.min(2400, Math.max(100, height))}px`;
        }
        if (event.data.ready !== false) markReady();
      }
      return;
    }
    onMessage(event.data);
  }

  window.addEventListener("message", receive);

  function remove() {
    window.removeEventListener("message", receive);
    media.removeEventListener("change", onSystemThemeChange);
    host.remove();
  }

  return { host, frame, remove, syncColorScheme, markReady };
}

function mountPayment(
  container: HTMLElement,
  { url, lang, theme, onStatus, onError, onReady }: PaymentMountOptions,
): PaymentHandle {
  const payment = new URL(url);
  if (payment.origin !== gateway || !/^\/pay\/[\w-]+$/.test(payment.pathname)) {
    throw new Error("Invalid RillPay payment URL");
  }
  let currentTheme = normalizeTheme(theme);
  payment.searchParams.set("embed", "1");
  payment.searchParams.set("parentOrigin", location.origin);
  if (lang) payment.searchParams.set("lang", lang);
  if (currentTheme) payment.searchParams.set("theme", currentTheme);

  const { host, frame, remove, syncColorScheme, markReady } = createFrame(
    "RillPay Payment",
    currentTheme,
    (message) => {
      if (message.type === "rillpay.payment" && isRecord(message.payment)) {
        onStatus?.(message.payment as unknown as PaymentStatus);
      }
      if (message.type === "rillpay.error") {
        markReady();
        const code =
          typeof message.code === "string" ? message.code : "payment_error";
        onError?.(new Error(code));
      }
    },
    onReady,
  );

  function setTheme(next: RillPayTheme) {
    const normalized = normalizeTheme(next);
    if (!normalized) return;
    currentTheme = normalized;
    syncColorScheme(normalized);
    frame.contentWindow?.postMessage(
      { type: "rillpay.theme", theme: normalized },
      gateway,
    );
  }

  frame.addEventListener("load", () => {
    if (currentTheme) setTheme(currentTheme);
  });
  frame.src = payment.href;
  host.append(frame);
  container.replaceChildren(host);
  return { destroy: remove, setTheme };
}

function mountDeposit(
  container: HTMLElement,
  {
    createSession,
    lang,
    appearance,
    theme,
    onError,
    onReady,
  }: DepositMountOptions,
): DepositHandle {
  let currentTheme = normalizeTheme(theme);
  const { host, frame, remove, syncColorScheme } = createFrame(
    "RillPay Deposit",
    currentTheme,
    (message) => {
      if (message.type === "rillpay.ready") {
        send();
        if (currentTheme) sendTheme(currentTheme);
      }
    },
    onReady,
  );

  let timer: ReturnType<typeof setTimeout> | undefined;
  let deadline = 0;
  let loading = false;
  let destroyed = false;
  let session: string | undefined;

  function send() {
    frame.contentWindow?.postMessage(
      { type: "rillpay.session", session },
      gateway,
    );
  }

  function sendTheme(next: RillPayTheme) {
    frame.contentWindow?.postMessage(
      { type: "rillpay.theme", theme: next },
      gateway,
    );
  }

  function setTheme(next: RillPayTheme) {
    const normalized = normalizeTheme(next);
    if (!normalized) return;
    currentTheme = normalized;
    syncColorScheme(normalized);
    if (frame.isConnected) sendTheme(normalized);
  }

  function resume() {
    if (document.hidden || destroyed) return;
    clearTimeout(timer);
    const delay = deadline - Date.now() - 60000;
    if (delay > 0) timer = setTimeout(resume, delay);
    else void refresh();
  }

  async function refresh() {
    if (destroyed || loading) return;
    clearTimeout(timer);
    loading = true;
    try {
      const result = await createSession();
      if (destroyed) return;
      const url = new URL(result.url);
      const expires = Date.parse(result.expires_at);
      if (
        url.origin !== gateway ||
        url.pathname !== "/widget/deposit" ||
        !url.hash ||
        !(expires > Date.now() + 60000)
      ) {
        throw new Error("Invalid or expired RillPay widget session");
      }
      session = url.hash.slice(1);
      deadline = expires;
      if (!frame.isConnected) {
        url.hash = "";
        if (lang) url.searchParams.set("lang", lang);
        if (appearance === "inline") {
          url.searchParams.set("appearance", "inline");
        }
        if (currentTheme) url.searchParams.set("theme", currentTheme);
        frame.src = url.href;
        host.append(frame);
        if (host.parentNode !== container) container.replaceChildren(host);
      } else {
        send();
      }
      timer = setTimeout(resume, deadline - Date.now() - 60000);
    } catch (error: unknown) {
      if (destroyed) return;
      const status = errorStatus(error);
      if (status === 401 || status === 403) destroy();
      else timer = setTimeout(resume, 15000);
      onError?.(error instanceof Error ? error : new Error(String(error)));
    } finally {
      loading = false;
    }
  }

  function destroy() {
    destroyed = true;
    clearTimeout(timer);
    window.removeEventListener("pageshow", resume);
    document.removeEventListener("visibilitychange", resume);
    remove();
    session = undefined;
  }

  window.addEventListener("pageshow", resume);
  document.addEventListener("visibilitychange", resume);
  container.replaceChildren(host);
  void refresh();
  return { destroy, refresh, setTheme };
}

window.RillPay = { mountPayment, mountDeposit };
