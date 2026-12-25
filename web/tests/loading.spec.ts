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
