// Load from the gateway with a classic script tag.
(() => {
  const gateway = new URL(document.currentScript.src).origin;

  // Styled in place because the host page may not allow added style sheets.
  function createLoader(title) {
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

  function createFrame(title, onMessage) {
    const host = document.createElement("div");
    host.style.cssText = "position:relative;width:100%;min-height:240px";
    const loader = createLoader(title);
    host.append(loader);
    const frame = document.createElement("iframe");
    frame.title = title;
    frame.allow = "clipboard-write";
    frame.referrerPolicy = "no-referrer";
    frame.style.cssText = "display:block;width:100%;height:240px;border:0";
    // The page in the frame shows its own loader from here on.
    function loaded() {
      loader.remove();
      host.style.minHeight = "";
    }
    frame.addEventListener("load", loaded);
    function receive(event) {
      if (event.origin !== gateway || event.source !== frame.contentWindow)
        return;
      loaded();
      if (event.data?.type === "rillpay.resize") {
        const height = event.data.height;
        if (Number.isFinite(height))
          frame.style.height = Math.min(2400, Math.max(100, height)) + "px";
      } else if (event.data) onMessage(event.data);
    }
    window.addEventListener("message", receive);
    function remove() {
      window.removeEventListener("message", receive);
      host.remove();
    }
    return { host, frame, remove };
  }

  function mountPayment(container, { url, lang, onStatus, onError }) {
    const payment = new URL(url);
    if (
      payment.origin !== gateway ||
      !/^\/pay\/[\w-]+$/.test(payment.pathname)
    ) {
      throw new Error("Invalid RillPay payment URL");
    }
    payment.searchParams.set("embed", "1");
    payment.searchParams.set("parentOrigin", location.origin);
    if (lang) payment.searchParams.set("lang", lang);
    const { host, frame, remove } = createFrame("RillPay Payment", (message) => {
      if (message.type === "rillpay.payment") onStatus?.(message.payment);
      if (message.type === "rillpay.error") onError?.(new Error(message.code));
    });
    frame.src = payment.href;
    host.append(frame);
    container.replaceChildren(host);
    return { destroy: remove };
  }

  function mountDeposit(
    container,
    { createSession, lang, appearance, onError },
  ) {
    const { host, frame, remove } = createFrame("RillPay Deposit", (message) => {
      if (message.type === "rillpay.ready") send();
    });
    let timer;
    let deadline = 0;
    let loading = false;
    let destroyed = false;
    let session;
    function send() {
      frame.contentWindow?.postMessage(
        { type: "rillpay.session", session },
        gateway,
      );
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
          if (appearance === "inline")
            url.searchParams.set("appearance", "inline");
          frame.src = url.href;
          host.append(frame);
          container.replaceChildren(host);
        } else send();
        timer = setTimeout(resume, deadline - Date.now() - 60000);
      } catch (error) {
        if (destroyed) return;
        if (error?.status === 401 || error?.status === 403) destroy();
        else timer = setTimeout(resume, 15000);
        onError?.(error);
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
    return { destroy, refresh };
  }
  window.RillPay = { mountPayment, mountDeposit };
})();
