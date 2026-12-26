import { expect, test, type Page } from "@playwright/test";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { origin } from "../../scripts/local-ports.ts";

// A real server, because Chrome keeps intercepted pages from loading localhost.
const shop = createServer((_, response) => {
  response.setHeader("content-type", "text/html");
  response.end(
    `<div id="host"></div><script src="${origin}/rillpay.js"></script>`,
  );
});
test.beforeAll(
  () => new Promise<void>((resolve) => shop.listen(0, "localhost", resolve)),
);
test.afterAll(() => {
  shop.closeAllConnections();
  shop.close();
});

function gate() {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => (open = resolve));
  return { open, opened };
}

/** Holds back every request for `url` until the gate opens. */
async function hold(page: Page, url: string | RegExp) {
  const { open, opened } = gate();
  await page.route(url, async (route) => {
    await opened;
    await route.fallback();
  });
  return open;
}

async function closeOrder(page: Page) {
  await page.route("**/api/**", (route) =>
    route.fulfill({ status: 404, json: { error: "NOT_FOUND" } }),
  );
}

async function openShop(page: Page) {
  await page.goto(`http://localhost:${(shop.address() as AddressInfo).port}/`);
}

test("The payment page shows a splash, then a skeleton", async ({ page }) => {
  await closeOrder(page);
  const answer = await hold(page, "**/api/checkout/**");
  const start = await hold(page, "**/src/main.tsx*");
  await page.goto("/pay/test", { waitUntil: "commit" });
  await expect(page.locator(".splash .brand")).toBeVisible();
  await expect(page.locator(".splash-track")).toBeVisible();
  start();
  await expect(page.locator(".loading-quote")).toBeVisible();
  await expect(page.locator(".splash")).toHaveCount(0);
  answer();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page.locator(".loading-quote")).toHaveCount(0);
});

test("The splash holds still for reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await hold(page, "**/src/main.tsx*");
  await page.goto("/pay/test", { waitUntil: "commit" });
  await expect(page.locator(".splash-track span")).toHaveCSS(
    "animation-name",
    "none",
  );
});

test("Checkout retries server errors without showing internal codes", async ({
  page,
}) => {
  await closeOrder(page);
  let attempts = 0;
  await page.route("**/api/checkout/v1/test", (route) => {
    attempts++;
    if (attempts > 3) return route.fallback();
    return route.fulfill({
      status: attempts === 1 ? 500 : 503,
      json: { error: attempts === 1 ? "INTERNAL_ERROR" : "RPC_ERROR" },
    });
  });
  await page.goto("/pay/test");
  const retry = page.getByRole("button", { name: "Try Again" });
  await expect(retry).toBeVisible({ timeout: 10000 });
  expect(attempts).toBe(3);
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.locator("body")).not.toContainText(
    /INTERNAL_ERROR|RPC_ERROR/,
  );
  await retry.click();
  await expect(page.getByRole("alert")).toBeVisible();
  expect(attempts).toBe(4);
});

test("An embedded payment has one loader at a time", async ({ page }) => {
  await closeOrder(page);
  const answer = await hold(page, "**/api/checkout/**");
  const start = await hold(page, "**/src/main.tsx*");
  const load = await hold(page, /\/pay\/test/);
  await openShop(page);
  await page.evaluate((url) => {
    const { RillPay } = window as unknown as {
      RillPay: { mountPayment: (el: Element, options: object) => unknown };
    };
    RillPay.mountPayment(document.querySelector("#host")!, { url });
  }, origin + "/pay/test");
  const loader = page.locator("#host").getByRole("progressbar");
  const frame = page.frameLocator("iframe");
  await expect(loader).toBeVisible();
  load();
  await expect(frame.locator(".splash-track")).toBeVisible();
  await expect(loader).toHaveCount(0);
  await expect(frame.locator(".splash .brand")).toBeHidden();
  await expect(frame.locator("body")).toHaveCSS(
    "background-color",
    "rgba(0, 0, 0, 0)",
  );
  start();
  await expect(frame.locator(".loading-quote")).toBeVisible();
  answer();
  await expect(frame.getByRole("alert")).toBeVisible();
});

test("The deposit widget recovers silently after an RPC outage", async ({
  page,
}) => {
  let attempts = 0;
  await page.route("**/api/widget/v1/deposit", (route) => {
    attempts++;
    if (attempts === 1)
      return route.fulfill({ status: 503, json: { error: "RPC_ERROR" } });
    return route.fulfill({
      json: {
        assets: [],
        quote: null,
        currency: "USD",
        expires_at: new Date(Date.now() + 900000).toISOString(),
        recent_transactions: [],
        pending_transactions: [],
      },
    });
  });
  await openShop(page);
  await page.evaluate((url) => {
    const frame = document.createElement("iframe");
    frame.src = url;
    document.body.append(frame);
  }, origin + "/widget/deposit#test");
  const widget = page.frameLocator("iframe");
  await expect(widget.getByText("No Payment Options")).toBeVisible();
  await expect(widget.getByRole("alert")).toHaveCount(0);
  expect(attempts).toBe(2);
});

test("A transfer waiting for finality shows a pending label without a count", async ({
  page,
}) => {
  await page.route("**/api/widget/v1/deposit", (route) =>
    route.fulfill({
      json: {
        assets: [],
        slots: [],
        quote: null,
        currency: "USD",
        expires_at: new Date(Date.now() + 900000).toISOString(),
        recent_transactions: [],
        pending_transactions: [
          {
            chain_id: 56,
            tx: "0x" + "a".repeat(64),
            token: "USDT",
            amount: "10",
            confirmation_mode: "finalized",
            confirmations: 1,
            required_confirmations: null,
          },
        ],
      },
    }),
  );
  await openShop(page);
  await page.evaluate((url) => {
    const frame = document.createElement("iframe");
    frame.src = url;
    document.body.append(frame);
  }, origin + "/widget/deposit?lang=zh-CN#test");
  const widget = page.frameLocator("iframe");
  await expect(widget.getByText("等待最终确认")).toBeVisible();
  await expect(widget.getByRole("progressbar")).toHaveCount(0);
});

test("The deposit widget loads while its session is created", async ({
  page,
}) => {
  await closeOrder(page);
  const answer = await hold(page, "**/api/widget/**");
  await openShop(page);
  await page.evaluate((url) => {
    const scope = window as unknown as {
      RillPay: { mountDeposit: (el: Element, options: object) => unknown };
      finish: () => void;
      widget: unknown;
    };
    scope.widget = scope.RillPay.mountDeposit(
      document.querySelector("#host")!,
      {
        createSession: () =>
          new Promise((resolve) => {
            scope.finish = () =>
              resolve({
                url,
                expires_at: new Date(Date.now() + 900000).toISOString(),
              });
          }),
      },
    );
  }, origin + "/widget/deposit#test");
  const loader = page.locator("#host").getByRole("progressbar");
  await expect(loader).toBeVisible();
  await expect(page.locator("iframe")).toHaveCount(0);
  await page.evaluate(() =>
    (window as unknown as { finish: () => void }).finish(),
  );
  await expect(
    page.frameLocator("iframe").locator(".loading-quote"),
  ).toBeVisible();
  await expect(loader).toHaveCount(0);
  answer();
  await expect(page.frameLocator("iframe").getByRole("alert")).toBeVisible();
  await page.evaluate(() =>
    (window as unknown as { widget: { destroy: () => void } }).widget.destroy(),
  );
  await expect(page.locator("#host > *")).toHaveCount(0);
});

test("The deposit widget supports dark mode, live setTheme, and unclipped recents", async ({
  page,
}) => {
  await page.route("**/api/widget/v1/deposit", (route) =>
    route.fulfill({
      json: {
        assets: [
          {
            id: "8453-USDC",
            chain: 8453,
            symbol: "USDC",
            contract: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
          },
        ],
        slots: [{ slot: 1, address: "0x" + "1".repeat(40) }],
        address_limit: 5,
        next_address_at: null,
        quote: {
          address: "0x" + "1".repeat(40),
          asset: "8453-USDC",
          minimum: "1",
          accumulated: "0",
          remaining: "1",
          rate: "1",
        },
        currency: "USD",
        expires_at: new Date(Date.now() + 900000).toISOString(),
        pending_transactions: [],
        recent_transactions: [
          {
            chain_id: 8453,
            tx: "0x5fa6dd" + "0".repeat(52) + "8c56ea",
            log_index: 0,
            address: "0x" + "1".repeat(40),
            token: "USDC",
            amount: "0.01",
            value: "0.01",
            status: "confirmed",
            credit_id: "cr_1",
            confirmed_at: "2026-12-25T04:01:00Z",
          },
        ],
      },
    }),
  );
  await openShop(page);
  await page.evaluate((url) => {
    const scope = window as unknown as {
      RillPay: {
        mountDeposit: (
          el: Element,
          options: object,
        ) => { destroy: () => void; setTheme: (t: string) => void };
      };
      widget: { destroy: () => void; setTheme: (t: string) => void };
      readyCount: number;
    };
    document.body.style.background = "#11141a";
    scope.readyCount = 0;
    scope.widget = scope.RillPay.mountDeposit(
      document.querySelector("#host")!,
      {
        lang: "zh-CN",
        appearance: "inline",
        theme: "dark",
        onReady: () => {
          scope.readyCount += 1;
        },
        createSession: () =>
          Promise.resolve({
            url,
            expires_at: new Date(Date.now() + 900000).toISOString(),
          }),
      },
    );
  }, origin + "/widget/deposit#test");

  const frame = page.locator("iframe");
  const widget = page.frameLocator("iframe");
  await expect(widget.locator("html")).toHaveClass(/dark/);
  await expect(frame).toHaveCSS("color-scheme", "dark");
  await expect(widget.locator("body")).toHaveCSS(
    "background-color",
    "rgba(0, 0, 0, 0)",
  );
  const settled = widget.locator(".payments .settled");
  await expect(settled).toHaveText("已入账");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { readyCount: number }).readyCount,
      ),
    )
    .toBe(1);
  // Must render on one line (never vertically squeezed) with zero horizontal scroll
  // and resolved semantic pill tokens (not transparent/initial).
  const metrics = await widget.locator(".payments").evaluate((el) => {
    const badgeEl = el.querySelector(".settled")!;
    const badge = badgeEl.getBoundingClientRect();
    const style = getComputedStyle(badgeEl);
    return {
      overflowX: el.scrollWidth - el.clientWidth,
      badgeHeight: badge.height,
      badgeWidth: badge.width,
      badgeBg: style.backgroundColor,
    };
  });
  expect(metrics.overflowX).toBeLessThanOrEqual(0);
  expect(metrics.badgeHeight).toBeLessThan(32);
  expect(metrics.badgeWidth).toBeGreaterThan(40);
  expect(metrics.badgeBg).not.toBe("rgba(0, 0, 0, 0)");

  // Live theme switch via setTheme() without iframe reload.
  await page.evaluate(() =>
    (
      window as unknown as { widget: { setTheme: (t: string) => void } }
    ).widget.setTheme("light"),
  );
  await expect(widget.locator("html")).not.toHaveClass(/dark/);
  await expect(frame).toHaveCSS("color-scheme", "light");
});

test("Unknown routes show a 404 page instead of a blank screen", async ({
  page,
}) => {
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({ json: { initial: false, live: true } }),
  );
  await page.goto("/does-not-exist");
  await expect(
    page.getByRole("heading", { name: "Page Not Found" }),
  ).toBeVisible();
  await expect(page.locator(".not-found-code")).toHaveText("404");
  await page.getByRole("button", { name: "Go Home" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.getByRole("heading", { name: "Sign In" })).toBeVisible();
});

test("Favicons are linked and served at the site root", async ({
  page,
  request,
}) => {
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({ json: { initial: false, live: true } }),
  );
  await page.goto("/");
  await expect(
    page.locator('link[rel="icon"][href="/favicon.ico"]'),
  ).toHaveCount(1);
  await expect(
    page.locator('link[rel="icon"][href="/favicon.svg"]'),
  ).toHaveCount(1);
  await expect(
    page.locator('link[rel="apple-touch-icon"][href="/apple-touch-icon.png"]'),
  ).toHaveCount(1);
  for (const [path, mime] of [
    ["/favicon.ico", /image\/(x-icon|vnd\.microsoft\.icon)/],
    ["/favicon.svg", /image\/svg\+xml/],
    ["/apple-touch-icon.png", /image\/png/],
  ] as const) {
    const response = await request.get(path);
    expect(response.status()).toBe(200);
    expect(response.headers()["content-type"]).toMatch(mime);
    expect((await response.body()).byteLength).toBeGreaterThan(0);
  }
});
