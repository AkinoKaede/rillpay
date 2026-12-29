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

test("The payment page keeps the splash until the order loads", async ({
  page,
}) => {
  await closeOrder(page);
  const answer = await hold(page, "**/api/checkout/**");
  const start = await hold(page, "**/src/main.tsx*");
  await page.goto("/pay/test", { waitUntil: "commit" });
  await expect(page.locator(".splash .brand")).toBeVisible();
  await expect(page.locator(".splash-track")).toBeVisible();
  start();
  await expect(page.locator('main.splash[role="status"] .brand')).toBeVisible();
  await expect(
    page.locator('main.splash[role="status"] .splash-track'),
  ).toBeVisible();
  await expect(page.locator(".loading-quote")).toHaveCount(0);
  answer();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page.locator(".splash")).toHaveCount(0);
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

test("An embedded payment keeps one continuous loader and defers onReady until content mounts", async ({
  page,
}) => {
  await closeOrder(page);
  const answer = await hold(page, "**/api/checkout/**");
  const start = await hold(page, "**/src/main.tsx*");
  const load = await hold(page, /\/pay\/test/);
  await openShop(page);
  await page.evaluate((url) => {
    const scope = window as unknown as {
      RillPay: { mountPayment: (el: Element, options: object) => unknown };
      readyCount: number;
    };
    scope.readyCount = 0;
    scope.RillPay.mountPayment(document.querySelector("#host")!, {
      url,
      onReady: () => {
        scope.readyCount += 1;
      },
    });
  }, origin + "/pay/test");
  const loader = page.locator("#host").getByRole("progressbar");
  const iframe = page.locator("#host iframe");
  const frame = page.frameLocator("iframe");
  await expect(loader).toBeVisible();
  await expect(iframe).toHaveCSS("visibility", "hidden");
  load();
  await expect(frame.locator(".splash-track")).toHaveCount(1);
  await expect(loader).toBeVisible();
  await expect(iframe).toHaveCSS("visibility", "hidden");
  expect(
    await page.evaluate(
      () => (window as unknown as { readyCount: number }).readyCount,
    ),
  ).toBe(0);
  start();
  await expect(
    frame.locator('main.splash[role="status"] .splash-track'),
  ).toHaveCount(1);
  await expect(frame.locator(".loading-quote")).toHaveCount(0);
  await expect(loader).toBeVisible();
  await expect(iframe).toHaveCSS("visibility", "hidden");
  expect(
    await page.evaluate(
      () => (window as unknown as { readyCount: number }).readyCount,
    ),
  ).toBe(0);
  answer();
  await expect(iframe).toHaveCSS("visibility", "visible");
  await expect(loader).toHaveCount(0);
  await expect(frame.getByRole("alert")).toBeVisible();
  await expect(frame.locator(".splash")).toHaveCount(0);
  await expect(frame.locator("body")).toHaveCSS(
    "background-color",
    "rgba(0, 0, 0, 0)",
  );
  expect(
    await page.evaluate(
      () => (window as unknown as { readyCount: number }).readyCount,
    ),
  ).toBe(1);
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

test("The deposit widget keeps one loader until ready and defers onReady until deposit data renders", async ({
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
        recent_transactions: [],
      },
    }),
  );
  const answer = await hold(page, "**/api/widget/**");
  await openShop(page);
  await page.evaluate((url) => {
    const scope = window as unknown as {
      RillPay: { mountDeposit: (el: Element, options: object) => unknown };
      finish: () => void;
      widget: unknown;
      readyCount: number;
      heightAtReady: number;
    };
    scope.readyCount = 0;
    scope.heightAtReady = 0;
    scope.widget = scope.RillPay.mountDeposit(
      document.querySelector("#host")!,
      {
        onReady: () => {
          scope.readyCount += 1;
          const frame = document.querySelector("#host iframe");
          scope.heightAtReady = frame
            ? Math.round(frame.getBoundingClientRect().height)
            : 0;
        },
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
  const iframe = page.locator("#host iframe");
  const frame = page.frameLocator("iframe");
  await expect(
    frame.locator('main.splash[role="status"] .splash-track'),
  ).toHaveCount(1);
  await expect(frame.locator(".loading-quote")).toHaveCount(0);
  await expect(loader).toBeVisible();
  await expect(iframe).toHaveCSS("visibility", "hidden");
  expect(
    await page.evaluate(
      () => (window as unknown as { readyCount: number }).readyCount,
    ),
  ).toBe(0);
  answer();
  await expect(iframe).toHaveCSS("visibility", "visible");
  await expect(loader).toHaveCount(0);
  await expect(frame.locator(".qr svg")).toBeVisible();
  await expect(frame.locator(".splash")).toHaveCount(0);
  await expect(frame.locator("body")).toHaveCSS(
    "background-color",
    "rgba(0, 0, 0, 0)",
  );
  const { readyCount, heightAtReady } = await page.evaluate(() => {
    const scope = window as unknown as {
      readyCount: number;
      heightAtReady: number;
    };
    return {
      readyCount: scope.readyCount,
      heightAtReady: scope.heightAtReady,
    };
  });
  expect(readyCount).toBe(1);
  expect(heightAtReady).toBeGreaterThan(240);
  await page.evaluate(() =>
    (window as unknown as { widget: { destroy: () => void } }).widget.destroy(),
  );
  await expect(page.locator("#host > *")).toHaveCount(0);
});

test("The deposit widget keeps its QR placeholder aligned in the right column while switching assets", async ({
  page,
}) => {
  const switchGate = gate();
  const assets = [
    {
      id: "8453-USDC",
      chain: 8453,
      symbol: "USDC",
      contract: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
    },
    {
      id: "137-USDT0",
      chain: 137,
      symbol: "USDT0",
      contract: "0xc2132D05D31c914a87C6611C10748AEb04B58e8F",
    },
  ];
  await page.route("**/api/widget/v1/deposit", async (route) => {
    const body = route.request().postDataJSON() as { asset?: string };
    if (body.asset === "137-USDT0") {
      await switchGate.opened;
    }
    const chosen = body.asset ?? "8453-USDC";
    await route.fulfill({
      json: {
        assets,
        slots: [{ slot: 1, address: "0x" + "1".repeat(40) }],
        address_limit: 5,
        next_address_at: null,
        quote: {
          address: "0x" + "1".repeat(40),
          asset: chosen,
          minimum: "1",
          accumulated: "0",
          remaining: "1",
          rate: "1",
        },
        currency: "USD",
        expires_at: new Date(Date.now() + 900000).toISOString(),
        pending_transactions: [],
        recent_transactions: [],
      },
    });
  });
  await page.setViewportSize({ width: 1024, height: 800 });
  await openShop(page);
  await page.evaluate((url) => {
    const { RillPay } = window as unknown as {
      RillPay: { mountDeposit: (el: Element, options: object) => unknown };
    };
    RillPay.mountDeposit(document.querySelector("#host")!, {
      createSession: () =>
        Promise.resolve({
          url,
          expires_at: new Date(Date.now() + 900000).toISOString(),
        }),
    });
  }, origin + "/widget/deposit#test");

  const widget = page.frameLocator("iframe");
  const initialQr = widget.locator(
    ".pay-card .details:not(.loading-quote) .qr",
  );
  await expect(initialQr).toBeVisible();
  const initialBox = await initialQr.boundingBox();
  expect(initialBox).not.toBeNull();

  await widget.getByRole("button", { name: /USDT0/ }).click();
  const skeletonQr = widget.locator(".pay-card .details.loading-quote .qr");
  await expect(skeletonQr).toBeVisible();
  const skeletonBox = await skeletonQr.boundingBox();
  expect(skeletonBox).not.toBeNull();
  expect(
    Math.abs(
      skeletonBox!.x +
        skeletonBox!.width / 2 -
        (initialBox!.x + initialBox!.width / 2),
    ),
  ).toBeLessThan(2);
  expect(Math.abs(skeletonBox!.width - initialBox!.width)).toBeLessThan(2);

  switchGate.open();
  await expect(skeletonQr).toHaveCount(0);
  await expect(initialQr).toBeVisible();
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

test("Grouped asset picker renders preset token icons for symbol variants", async ({
  page,
}) => {
  const expiresAt = new Date(Date.now() + 900000).toISOString();
  await page.route("**/api/checkout/v1/test*", (route) =>
    route.fulfill({
      json: {
        live: true,
        pending_transactions: [],
        recent_transactions: [],
        order: {
          id: "ord_test",
          token: "test",
          name: "Demo Shop",
          reference: "ref_1",
          kind: "payment",
          fiat: "USD",
          amount: "10",
          paid: "0",
          remaining: "10",
          credited: "0",
          deposit_precision: null,
          status: "open",
          mixed: false,
          tolerance: "0",
          created: new Date().toISOString(),
          expires_at: expiresAt,
          expired: false,
          pending: "0",
        },
        assets: [
          {
            id: "1-ETH",
            chain: 1,
            symbol: "ETH",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.00032",
          },
          {
            id: "1-USDT",
            chain: 1,
            symbol: "USDT",
            contract: "0xdAC17F958D2ee523a2206206994597C13D831ec7",
            decimals: 6,
            enabled: true,
            connected: true,
            min_deposit: "0.5",
          },
          {
            id: "137-USDC",
            chain: 137,
            symbol: "USDC",
            contract: "0x3c499c542cEF5E3811e1192ce70d8cC03d5c3359",
            decimals: 6,
            enabled: true,
            connected: true,
            min_deposit: "0.01",
          },
          {
            id: "137-USDC.e",
            chain: 137,
            symbol: "USDC.e",
            contract: "0x2791Bca1f2de4661ED88A30C99A7a9449Aa84174",
            decimals: 6,
            enabled: true,
            connected: true,
            min_deposit: "0.01",
          },
          {
            id: "1-USDS",
            chain: 1,
            symbol: "USDS",
            contract: "0xdC035D45d973E3EC169d2276DDab16f1e407384F",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.5",
          },
          {
            id: "137-USDT0",
            chain: 137,
            symbol: "USDT0",
            contract: "0xc2132D05D31c914a87C6611C10748AEb04B58e8F",
            decimals: 6,
            enabled: true,
            connected: true,
            min_deposit: "0.01",
          },
          {
            id: "100-XDAI",
            chain: 100,
            symbol: "XDAI",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.01",
          },
          {
            id: "143-MON",
            chain: 143,
            symbol: "MON",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "1.2",
          },
          {
            id: "146-S",
            chain: 146,
            symbol: "S",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "19.5",
          },
          {
            id: "196-OKB",
            chain: 196,
            symbol: "OKB",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.01",
          },
          {
            id: "80094-BERA",
            chain: 80094,
            symbol: "BERA",
            contract: "",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.16",
          },
          {
            id: "8453-cbBTC",
            chain: 8453,
            symbol: "cbBTC",
            contract: "0xcbB7C0000aB88B473b1f5aFd9ef808440eed33Bf",
            decimals: 8,
            enabled: true,
            connected: true,
            min_deposit: "0.00001",
          },
          {
            id: "1-wstETH",
            chain: 1,
            symbol: "wstETH",
            contract: "0x7f39C581F595B53c5cb19bD0b3f8dA6c935E2Ca0",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.00032",
          },
          {
            id: "1-USDe",
            chain: 1,
            symbol: "USDe",
            contract: "0x4c9EDD5852cd905f086C759E8383e09bff1E68B3",
            decimals: 18,
            enabled: true,
            connected: true,
            min_deposit: "0.5",
          },
        ],
        address_limit: 5,
        next_address_at: null,
        slots: [],
      },
    }),
  );
  await page.goto("/pay/test");
  const symbols = page.locator(".asset-grid.symbols");
  await expect(symbols).toBeVisible();
  for (const symbol of [
    "ETH",
    "USDT",
    "USDC",
    "USDC.e",
    "USDS",
    "USDT0",
    "XDAI",
    "MON",
    "S",
    "OKB",
    "BERA",
    "cbBTC",
    "wstETH",
    "USDe",
  ]) {
    const img = symbols
      .getByRole("button", { name: symbol, exact: true })
      .locator(".coin img");
    await expect(img).toHaveCount(1);
    await expect(img).toHaveAttribute("src", /^data:image\/svg\+xml,/);
  }
  const usdtSrc = await symbols
    .getByRole("button", { name: "USDT", exact: true })
    .locator(".coin img")
    .getAttribute("src");
  const usdt0Src = await symbols
    .getByRole("button", { name: "USDT0", exact: true })
    .locator(".coin img")
    .getAttribute("src");
  const usdcSrc = await symbols
    .getByRole("button", { name: "USDC", exact: true })
    .locator(".coin img")
    .getAttribute("src");
  const usdceSrc = await symbols
    .getByRole("button", { name: "USDC.e", exact: true })
    .locator(".coin img")
    .getAttribute("src");
  expect(usdt0Src).not.toBe(usdtSrc);
  expect(usdceSrc).toBe(usdcSrc);
});

test("Asset picker switches direct threshold responsively between wide and narrow cards", async ({
  page,
}) => {
  const expiresAt = new Date(Date.now() + 900000).toISOString();
  await page.route("**/api/checkout/v1/responsive*", (route) =>
    route.fulfill({
      json: {
        live: true,
        pending_transactions: [],
        recent_transactions: [],
        order: {
          id: "ord_resp",
          token: "responsive",
          name: "Demo Shop",
          reference: "ref_resp",
          kind: "payment",
          fiat: "USD",
          amount: "25",
          paid: "0",
          remaining: "25",
          credited: "0",
          deposit_precision: null,
          status: "open",
          mixed: false,
          tolerance: "0",
          created: new Date().toISOString(),
          expires_at: expiresAt,
          expired: false,
          pending: "0",
        },
        assets: [
          [1, "ETH"],
          [1, "USDT"],
          [1, "USDC"],
          [8453, "ETH"],
          [8453, "USDC"],
          [137, "USDT0"],
          [56, "USDT"],
          [42161, "USDC"],
        ].map(([chain, symbol]) => ({
          id: `${chain}-${symbol}`,
          chain,
          symbol,
          contract:
            symbol === "ETH"
              ? ""
              : "0x1000000000000000000000000000000000000001",
          decimals: symbol === "ETH" ? 18 : 6,
          enabled: true,
          connected: true,
          min_deposit: "0.01",
        })),
        address_limit: 5,
        next_address_at: null,
        slots: [],
      },
    }),
  );
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/pay/responsive");
  const direct = page.locator(".asset-grid.direct.compact");
  await expect(direct).toBeVisible();
  await expect(direct.getByRole("button")).toHaveCount(8);
  const first = await direct.getByRole("button").nth(0).boundingBox();
  const second = await direct.getByRole("button").nth(1).boundingBox();
  expect(first && second && Math.abs(first.y - second.y)).toBeLessThan(2);

  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator(".asset-grid.symbols")).toBeVisible();

  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(direct).toBeVisible();
});

test("Passkey sign-in works without entering a username", async ({ page }) => {
  let passkeyPayload: Record<string, unknown> | null = null;
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({
      json: {
        initial: false,
        live: true,
        testing: false,
        captcha: null,
        user: null,
      },
    }),
  );
  await page.route("**/api/admin/v1/auth-passkey", async (route) => {
    passkeyPayload = route.request().postDataJSON() as Record<string, unknown>;
    await route.fulfill({
      status: 400,
      json: { error: "LOGIN_FAILED" },
    });
  });
  await page.goto("/");
  const passkeyButton = page.getByRole("button", { name: /passkey/i });
  await expect(passkeyButton).toBeEnabled();
  await passkeyButton.click();
  await expect.poll(() => passkeyPayload).toEqual({ captcha: "" });
});

test("Pages set hyphen-separated titles across auth, 404, dashboard, and checkout", async ({
  page,
}) => {
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({ json: { initial: false, live: true } }),
  );
  await page.goto("/does-not-exist");
  await expect(page).toHaveTitle("Page Not Found - RillPay");
  await page.getByRole("button", { name: "Go Home" }).click();
  await expect(page).toHaveTitle("Sign In - RillPay");

  await page.unroute("**/api/admin/v1/auth-status");
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({ json: { initial: true, live: true } }),
  );
  await page.goto("/");
  await expect(page).toHaveTitle("Create Account - RillPay");

  await page.unroute("**/api/admin/v1/auth-status");
  await page.route("**/api/admin/v1/auth-status", (route) =>
    route.fulfill({
      json: {
        initial: false,
        live: true,
        user: {
          name: "admin",
          role: "owner",
          role_display_name: "Owner",
          parent_name: null,
          all_applications: true,
          application_ids: [],
          permissions: ["*:*"],
          can_create_independent_users: true,
        },
      },
    }),
  );
  await page.route("**/api/admin/v1/overview", (route) =>
    route.fulfill({
      json: {
        applications: [
          {
            id: "default",
            name: "Default Application",
            enabled: true,
            deposit_currency: "USD",
            deposit_precision: 2,
            deposit_convert: true,
            webhook: null,
            ip_allowlist: null,
            keyed: false,
          },
        ],
        assets: [],
        config: {
          mode: "auto",
          ttl: 900,
          threshold: "10",
          fee_bps: 0,
          auto_sweep: true,
        },
        chains: [],
        networks: [8453],
        network_settings: [{ chain: 8453, display_name: null }],
        network: {
          deployer: "0x0000000000000000000000000000000000000001",
          registry: "0x0000000000000000000000000000000000000002",
          factory: "0x0000000000000000000000000000000000000003",
        },
      },
    }),
  );
  await page.route("**/api/admin/v1/stats", (route) =>
    route.fulfill({
      json: {
        period: "7d",
        received: "0",
        orders: 0,
        paid: 0,
        expired: 0,
        pending_sweep: "0",
        avg_payment_seconds: null,
        series: [],
        by_network: [],
        by_asset: [],
        recent: [],
        alerts: {
          review: 0,
          dead_webhooks: 0,
          low_fee_wallets: 0,
          unhealthy_networks: 0,
        },
      },
    }),
  );
  await page.route("**/api/admin/v1/rpc-nodes", (route) =>
    route.fulfill({
      json: {
        networks: [
          {
            chain: 8453,
            accepting: true,
            disabled: false,
            starting: false,
            display_name: null,
            poll_interval_ms: null,
            default_poll_interval_ms: 4000,
            monitoring: false,
            mode: "confirmations",
            depth: 1,
            default_confirmation_mode: "confirmations",
            default_confirmations: 1,
            discovered_at: null,
            live_roles: true,
          },
        ],
        nodes: [],
        blocked_hosts: [],
        local: [],
      },
    }),
  );
  await page.route("**/api/admin/v1/wallets", (route) =>
    route.fulfill({ json: [] }),
  );
  await page.goto("/");
  await expect(page).toHaveTitle("Dashboard - RillPay");
  await page.goto("/?page=orders");
  await expect(page).toHaveTitle("Orders - RillPay");
  await page.goto("/?page=sweeps&tab=fees");
  await expect(page).toHaveTitle("Fee Wallets - Sweeps - RillPay");
  await page.goto("/?page=networks&chain=8453&tab=assets");
  await expect(page).toHaveTitle("Assets - Base - Networks - RillPay");

  const expiresAt = new Date(Date.now() + 900000).toISOString();
  await page.route("**/api/checkout/v1/open-order*", (route) =>
    route.fulfill({
      json: {
        live: true,
        pending_transactions: [],
        recent_transactions: [],
        order: {
          id: "ord_open",
          token: "open-order",
          name: "Acme Shop",
          reference: "ref-open",
          kind: "payment",
          fiat: "USD",
          amount: "25",
          paid: "0",
          remaining: "25",
          credited: "0",
          deposit_precision: null,
          status: "open",
          mixed: false,
          tolerance: "0",
          created: new Date().toISOString(),
          expires_at: expiresAt,
          expired: false,
          pending: "0",
        },
        assets: [],
        address_limit: 5,
        next_address_at: null,
        slots: [],
      },
    }),
  );
  await page.goto("/pay/open-order");
  await expect(page).toHaveTitle("25 USD - Acme Shop");

  await page.route("**/api/checkout/v1/paid-order*", (route) =>
    route.fulfill({
      json: {
        live: true,
        pending_transactions: [],
        recent_transactions: [],
        order: {
          id: "ord_paid",
          token: "paid-order",
          name: "Acme Shop",
          reference: "ref-paid",
          kind: "payment",
          fiat: "USD",
          amount: "25",
          paid: "25",
          remaining: "0",
          credited: "25",
          deposit_precision: null,
          status: "paid",
          mixed: false,
          tolerance: "0",
          created: new Date().toISOString(),
          expires_at: expiresAt,
          expired: false,
          pending: "0",
        },
        assets: [],
        address_limit: 5,
        next_address_at: null,
        slots: [],
      },
    }),
  );
  await page.goto("/pay/paid-order");
  await expect(page).toHaveTitle("Payment Received - Acme Shop");
});
