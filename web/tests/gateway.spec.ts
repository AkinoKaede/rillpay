import { expect, test } from "@playwright/test";
import { apiPort, devnets, origin } from "../../scripts/local-ports.ts";
import type { Asset } from "../src/lib/types";
import { client, ready } from "@serenity-kit/opaque";
import { createHash, createHmac, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";

const backend = `http://127.0.0.1:${apiPort}`;

/** The code an authenticator app shows, `offset` 30-second steps from now. */
function authenticatorCode(secret: string, offset: number) {
  const bits = secret
    .split("")
    .map((c) =>
      "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
        .indexOf(c)
        .toString(2)
        .padStart(5, "0"),
    )
    .join("");
  const key = Buffer.from(
    bits.match(/.{8}/g)!.map((byte) => parseInt(byte, 2)),
  );
  const step = Buffer.alloc(8);
  step.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000) + offset));
  const hash = createHmac("sha1", key).update(step).digest();
  const value = hash.readUInt32BE(hash[19] & 15) & 0x7fffffff;
  return String(value % 1000000).padStart(6, "0");
}

test("A shared receiver credits each transfer once across network and address changes", async ({
  page,
  request,
  browser,
}) => {
  test.slow();
  const post = async (path: string, data: unknown = {}) => {
    // Keep fixture traffic from the customer and the operator separate from the live browser.
    const customer = path.startsWith("/api/checkout/v1/");
    const reply = customer
      ? await request.post(backend + path, {
          data,
          headers: { "X-Forwarded-For": "198.51.100.20" },
        })
      : await page.request.post(`http://localhost:${apiPort}${path}`, {
          data,
          headers: { origin, "X-Forwarded-For": "203.0.113.21" },
        });
    if (!reply.ok()) throw new Error(await reply.text());
    return reply.json();
  };
  const depositDetails = (id: string, options: object = {}) =>
    post("/api/admin/v1/deposit-address", { id, ...options });
  async function paymentWidget(url: string) {
    const host = await page.context().newPage();
    await host.goto(backend + "/health");
    await host.addScriptTag({ url: origin + "/rillpay.js" });
    await host.evaluate((url) => {
      const container = document.createElement("div");
      document.body.append(container);
      const sdk = (
        window as unknown as {
          RillPay: {
            mountPayment: (
              el: HTMLElement,
              options: object,
            ) => { destroy: () => void };
          };
        }
      ).RillPay;
      const widget = sdk.mountPayment(container, {
        url,
        lang: "en-US",
        onStatus(payment: {
          status: string;
          confirming: boolean;
          paid: string;
        }) {
          container.dataset.status = payment.status;
          container.dataset.confirming = String(payment.confirming);
          container.dataset.paid = payment.paid;
        },
      });
      const close = document.createElement("button");
      close.textContent = "Unmount";
      close.onclick = widget.destroy;
      document.body.prepend(close);
    }, url);
    return host;
  }
  const anvil = async (chain: number, method: string, params: unknown[]) => {
    const { port } = devnets.find((n) => n.id === chain)!;
    const res = await page.request.post("http://127.0.0.1:" + port, {
      data: { jsonrpc: "2.0", id: 1, method, params },
    });
    const reply = await res.json();
    expect(reply.error).toBeUndefined();
    return reply.result;
  };
  const send = async (
    asset: Pick<Asset, "chain" | "contract" | "decimals">,
    receiver: string,
    amount: string,
  ) => {
    const [from] = await anvil(asset.chain, "eth_accounts", []);
    const [whole, fraction = ""] = amount.split(".");
    const units = BigInt(whole + fraction.padEnd(asset.decimals, "0")).toString(
      16,
    );
    const transfer =
      BigInt(asset.contract) === 0n
        ? { to: receiver, value: "0x" + units }
        : {
            to: asset.contract,
            data:
              "0xa9059cbb" +
              receiver.slice(2).padStart(64, "0") +
              units.padStart(64, "0"),
          };
    return anvil(asset.chain, "eth_sendTransaction", [{ from, ...transfer }]);
  };
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  expect(await post("/api/admin/v1/auth-status")).toMatchObject({
    initial: true,
    testing: true,
  });
  await page.goto("/");
  await page.getByLabel("Username").fill("test-admin");
  const password = randomBytes(32).toString("hex");
  await page.getByLabel("Password").fill(password);
  await button("Create Account").click();
  await expect(
    page.getByRole("heading", { name: "Recent Orders" }),
  ).toBeVisible({ timeout: 15000 });
  await test.step("An account manages its authenticator app and passkeys", async () => {
    const device = await page.context().newCDPSession(page);
    await device.send("WebAuthn.enable");
    await device.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
      },
    });
    const code = page.getByLabel("Verification Code");
    const dialog = page.getByRole("dialog");
    await button("Security").click();
    await button("Configure").click();
    const secret = (await page.locator(".totp-setup code").textContent())!;
    // Each step is accepted once, so every use below takes a later one.
    await code.fill(authenticatorCode(secret, 5));
    await button("Confirm").click();
    await expect(page.getByText(/^That code is incorrect/)).toBeVisible();
    await code.fill(authenticatorCode(secret, -1));
    await button("Confirm").click();
    await expect(button("Disable")).toBeVisible();

    await button("Add").click();
    await page.getByLabel("Passkey Name").fill("Test Key");
    await button("Continue").click();
    const passkey = page.getByRole("listitem").filter({ hasText: "Test Key" });
    await expect(passkey).toContainText("Not Used Yet");

    await button("Sign Out").click();
    await page.getByLabel("Username").fill("test-admin");
    await page.getByLabel("Password").fill(password);
    await button("Sign In").click();
    await page
      .getByLabel("Two-Factor Authentication")
      .fill(authenticatorCode(secret, 0));
    await button("Sign In").click();
    await button("Sign Out").click();
    await page.getByRole("button", { name: /passkey/i }).click();
    await button("Security").click();
    await expect(passkey).toContainText("Last Used");
    await button("Sign Out").click();
    await page.getByLabel("Username").fill("test-admin");
    await page.getByRole("button", { name: /passkey/i }).click();
    await button("Security").click();
    await expect(passkey).toContainText("Last Used");

    const replacement = randomBytes(32).toString("hex");
    const change = async (current: string, confirmation = replacement) => {
      await dialog.getByLabel("Current Password").fill(current);
      await dialog
        .getByLabel("New Password", { exact: true })
        .fill(replacement);
      await dialog.getByLabel("Confirm New Password").fill(confirmation);
      await dialog.getByRole("button", { name: "Change Password" }).click();
    };
    await button("Change Password").click();
    await code.fill(authenticatorCode(secret, 5));
    const refused = page.waitForResponse("**/auth-password-finish");
    await change(password);
    expect(await (await refused).json()).toEqual({ error: "INVALID_CODE" });
    await dialog.getByRole("button", { name: "Cancel" }).click();

    await button("Disable").click();
    await code.fill(authenticatorCode(secret, 1));
    await dialog.getByRole("button", { name: "Disable" }).click();
    await expect(button("Configure")).toBeVisible();
    await button("Delete Test Key").click();
    await dialog.getByRole("button", { name: "Delete" }).click();
    await expect(passkey).toHaveCount(0);
    await device.detach();

    await button("Change Password").click();
    await change(password, password);
    await expect(
      page.getByText("The new passwords do not match."),
    ).toBeVisible();
    await change(replacement);
    await expect(
      page.getByText("The current password is incorrect."),
    ).toBeVisible();
    // A sign-in started with the old password must not outlive it.
    await ready;
    const begin = async (operation: string, name: string) => {
      const { startLoginRequest, clientLoginState } = client.startLogin({
        password,
      });
      const { registrationRequest } = client.startRegistration({ password });
      const { nonce, options } = await post("/api/admin/v1/" + operation, {
        name,
        message: startLoginRequest,
        registration: registrationRequest,
      });
      return { nonce, loginResponse: options, clientLoginState };
    };
    await expect(begin("auth-password", "someone-else")).rejects.toThrow(
      "FORBIDDEN",
    );
    const { nonce, ...started } = await begin("auth-login", "test-admin");
    const session = async () =>
      (await page.context().cookies()).find((c) => c.name === "rill")!.value;
    const before = await session();
    const signedIn = async (token: string) => {
      const reply = await request.post(backend + "/api/admin/v1/auth-status", {
        data: {},
        headers: { origin, cookie: `rill=${token}` },
      });
      return (await reply.json()).user?.name;
    };
    expect(await signedIn(before)).toBe("test-admin");
    await change(password);
    await expect(page.getByText("Password Changed")).toBeVisible();
    expect(await signedIn(before)).toBeUndefined();
    expect(await signedIn(await session())).toBe("test-admin");
    const proof = client.finishLogin({ password, ...started })!;
    await expect(
      post("/api/admin/v1/auth-login-finish", {
        name: "test-admin",
        nonce,
        message: proof.finishLoginRequest,
      }),
    ).rejects.toThrow("LOGIN_FAILED");

    await button("Sign Out").click();
    await page.getByLabel("Username").fill("test-admin");
    await page.getByLabel("Password").fill(password);
    await button("Sign In").click();
    await expect(page.getByText(/^Sign-in failed/)).toBeVisible();
    await page.getByLabel("Password").fill(replacement);
    await button("Sign In").click();
    await button("Dashboard").click();
  });
  await test.step("Dashboard, public catalog and gas wallets", async () => {
    await expect(
      page.getByRole("heading", { name: "Recent Orders" }),
    ).toBeVisible();
    const schema = await (await page.request.get("/openapi/v1.json")).json();
    expect(schema.info.title).toBe("RillPay Application API");
    expect(schema.paths["/api/v1/payments"].post).toBeDefined();
    expect(schema.paths["/api/v1/transactions"].post).toBeDefined();
    expect(schema.paths["/api/v1/orders/{id}"].get).toBeDefined();
    expect(schema.paths["/api/v1/orders/{id}/transactions"].get).toBeDefined();
    expect(schema.paths["/api/v1/addresses"].post).toBeDefined();
    expect(
      schema.components.schemas.OrderDetails.properties.pending_transactions,
    ).toBeDefined();
    expect(schema.components.schemas.Order.oneOf).toHaveLength(2);
    expect((await page.request.get("/docs/v1")).ok()).toBeTruthy();
    const policies = await (await page.request.get("/api/v1/networks")).json();
    expect(policies).toHaveLength(devnets.length);
    expect(policies).toContainEqual(
      expect.objectContaining({
        chain_id: 56,
        default_confirmation_mode: "finalized",
        confirmation_mode: "finalized",
        required_confirmations: null,
      }),
    );
    expect(policies).toContainEqual(
      expect.objectContaining({
        chain_id: 137,
        default_confirmation_mode: "finalized",
        confirmation_mode: "confirmations",
        required_confirmations: 1,
      }),
    );
    for (const chain of [
      10, 130, 196, 480, 5000, 8453, 42161, 42220, 57073, 59144, 534352,
    ]) {
      expect(policies).toContainEqual(
        expect.objectContaining({
          chain_id: chain,
          default_confirmation_mode: "confirmations",
          default_confirmations: 1,
          confirmation_mode: "confirmations",
          required_confirmations: 1,
        }),
      );
    }
    const wallets = await post("/api/admin/v1/gas-wallets", { refresh: true });
    expect(wallets).toHaveLength(devnets.length);
    expect(
      wallets.every(
        (w: { wallet: { balance: string } }) => Number(w.wallet.balance) > 0,
      ),
    ).toBe(true);
    const inventory = await post("/api/admin/v1/rpc-nodes");
    expect(inventory.nodes.length).toBeGreaterThan(500);
    expect(
      inventory.nodes.filter((n: { chain: number }) => n.chain === 56).length,
    ).toBeGreaterThanOrEqual(60);
    const urls = "https://fixture.invalid/rpc";
    const summary = await page.request.get("/api/admin/v1/dashboard/overview");
    expect(summary.ok()).toBe(true);
    expect((await summary.json()).networks).toHaveLength(devnets.length);
    expect(
      (
        await (
          await page.request.get("/api/admin/v1/sweeps/wallets/56/balance")
        ).json()
      ).wallet.symbol,
    ).toBe("BNB");
    await post("/api/admin/v1/rpc-save", { chain: 56, urls, key: "fixture" });
    const saved = (await post("/api/admin/v1/rpc-nodes")).nodes.find(
      (n: { url: string }) => n.url === urls,
    );
    expect(saved.keyed).toBe(true);
    expect(saved).not.toHaveProperty("credential");
    const node = "/api/admin/v1/rpc/nodes/" + saved.id;
    const headers = { origin };
    expect(
      (
        await page.request.patch(node, {
          headers,
          data: { weight: 3, pinned: true },
        })
      ).ok(),
    ).toBe(true);
    await post(node + "/test");
    await expect
      .poll(
        async () => {
          const response = await page.request.get("/api/admin/v1/rpc/nodes");
          const item = (await response.json()).nodes.find(
            (n: { id: number }) => n.id === saved.id,
          );
          return item.health;
        },
        { timeout: 12000, intervals: [1000] },
      )
      .toBe("degraded");
    await post("/api/admin/v1/rpc-toggle", {
      chain: 56,
      ids: [saved.id],
      enabled: false,
    });
    expect((await page.request.delete(node, { headers })).ok()).toBe(true);
    await button("Networks").click();
    await page.getByRole("button", { name: /Base/ }).click();
    await expect(button("Add")).toBeVisible();
    await page.getByRole("tab", { name: "Settings" }).click();
    await button("Mode: Confirmations").click();
    await page.getByRole("menuitem", { name: "Safe Block" }).click();
    await button("Reset (1)").click();
    await expect(button("Mode: Confirmations")).toBeVisible();
    await page.getByRole("button", { name: /BNB Smart Chain/ }).click();
    const confirmations = page.locator(".network-settings section").filter({
      has: page.getByRole("heading", { name: "Confirmations" }),
    });
    await button("Mode: Finalized Block").click();
    await page.getByRole("menuitem", { name: "Safe Block" }).click();
    await expect(confirmations.getByRole("spinbutton")).toBeHidden();
    await button("Reset (Finalized Block)").click();
    await button("Mode: Finalized Block").click();
    await page.getByRole("menuitem", { name: "Confirmations" }).click();
    await expect(confirmations.getByRole("spinbutton")).toHaveValue("15");
    await confirmations.getByRole("spinbutton").fill("3");
    await confirmations.getByRole("button", { name: "Save" }).click();
    await expect
      .poll(
        async () =>
          (await post("/api/admin/v1/rpc-nodes")).networks.find(
            (n: { chain: number }) => n.chain === 56,
          ).depth,
      )
      .toBe(3);
    await button("Dashboard").click();
    await page
      .getByRole("heading", { name: "Sweep Fees" })
      .locator("..")
      .getByRole("button", { name: "View" })
      .click();
    await expect(button("Sweeps")).toHaveAttribute("aria-current", "page");
    await expect(
      page.getByRole("tab", { name: "Fee Wallets" }),
    ).toHaveAttribute("aria-selected", "true");
    await expect(page.getByText("Executor", { exact: true })).toBeVisible();
    await page.setViewportSize({ width: 360, height: 800 });
    await expect(
      page.getByRole("heading", { name: "Native Token Balances" }),
    ).toBeVisible();
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth),
    ).toBeLessThanOrEqual(360);
    await page.getByRole("tab", { name: "Pending Sweep" }).click();
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(
      page.getByRole("heading", { name: "Hot Wallets" }),
    ).toBeVisible();
    const walletPanel = page.locator("section.panel").filter({
      has: page.getByRole("heading", { name: "Hot Wallets" }),
    });
    await expect(walletPanel.locator("code.full-address")).toHaveCount(2);
    await page.getByRole("tab", { name: "Settings" }).click();
    await expect(page.getByLabel("Batch Value", { exact: true })).toHaveValue(
      "50",
    );
    await expect(
      page.getByLabel("Single Balance", { exact: true }),
    ).toHaveValue("1000");
    await expect(page.getByLabel("Balance Count", { exact: true })).toHaveValue(
      "16",
    );
    await expect(page.getByLabel("Max Wait", { exact: true })).toHaveValue(
      "24",
    );
    await expect(page.getByLabel("Fee Cap (%)", { exact: true })).toHaveValue(
      "1",
    );
  });
  const dashboard = await post("/api/admin/v1/overview");
  expect(
    dashboard.assets
      .filter((a: { enabled: boolean }) => a.enabled)
      .map((a: { id: string }) => a.id),
  ).toEqual(["1-ETH"]);
  const { signedPost, readOrder } =
    await test.step("Application IP rules use the gateway's client address", async () => {
      await button("Settings").click();
      const field = page.getByLabel("API IP Allowlist");
      await expect(field).toHaveValue("");
      await field.fill("192.0.2.8/24\n::ffff:192.0.2.5/120\n2001:db8::1/128");
      await button("Save").click();
      await expect(field).toHaveValue("192.0.2.0/24\n2001:db8::1/128");

      const settings = {
        auto_sweep: false,
        threshold: "20",
        fee_bps: 125,
      };
      const invalid = await page.request.post("/api/admin/v1/settings", {
        headers: { origin },
        data: { ...settings, ip_allowlist: ["192.0.2.5/33"] },
      });
      expect(await invalid.json()).toEqual({ error: "INVALID_IP_ALLOWLIST" });
      await post("/api/admin/v1/sweep-settings", settings);
      const { config, applications } = await post("/api/admin/v1/overview");
      expect(config.fee_bps).toBe(125);
      expect(config.sweep_currency).toBe("USD");
      expect(config.large_threshold).toBe("1000");
      expect(config.batch_trigger).toBe(16);
      expect(config.max_wait_hours).toBe(24);
      expect(config).not.toHaveProperty("gas_cap");
      expect(applications[0].ip_allowlist).toEqual([
        "192.0.2.0/24",
        "2001:db8::1/128",
      ]);

      const noTriggers = await page.request.post(
        "/api/admin/v1/sweep-settings",
        {
          headers: { origin },
          data: {
            auto_sweep: true,
            sweep_currency: "EUR",
            threshold: null,
            large_threshold: null,
            batch_trigger: null,
            max_wait_hours: null,
            fee_bps: 100,
          },
        },
      );
      expect(await noTriggers.json()).toEqual({ error: "INVALID_INPUT" });

      await post("/api/admin/v1/sweep-settings", {
        auto_sweep: true,
        sweep_currency: "EUR",
        threshold: "40",
        large_threshold: null,
        batch_trigger: 12,
        max_wait_hours: 18,
        fee_bps: 150,
      });
      const updatedSweep = await post("/api/admin/v1/overview");
      expect(updatedSweep.config.sweep_currency).toBe("EUR");
      expect(updatedSweep.config.threshold).toBe("40");
      expect(updatedSweep.config.large_threshold).toBeNull();
      expect(updatedSweep.config.batch_trigger).toBe(12);
      expect(updatedSweep.config.max_wait_hours).toBe(18);
      expect(updatedSweep.config.fee_bps).toBe(150);
      await post("/api/admin/v1/sweep-settings", {
        auto_sweep: false,
        sweep_currency: "USD",
        threshold: "20",
        large_threshold: "1000",
        batch_trigger: 16,
        max_wait_hours: 24,
        fee_bps: 125,
      });

      const { keyid, secret } = await post("/api/admin/v1/keys");
      expect(keyid).toBe("default");
      const hook = await post("/api/admin/v1/keys", { replace: "webhook" });
      expect(Object.keys(hook)).toEqual(["webhookSecret"]);
      const unknown = await page.request.post("/api/admin/v1/keys", {
        headers: { origin },
        data: { replace: "all" },
      });
      expect(await unknown.json()).toEqual({ error: "INVALID_INPUT" });
      const order_id = randomBytes(12).toString("hex");
      const destination =
        "https://shop.example/orders/" + order_id + "?source=checkout#receipt";
      const data = JSON.stringify({
        order_id,
        redirect_url: destination,
        currency: "USD",
        amount: "24.99",
      });
      const signedPayment = (
        forwarded: string,
        gateway = backend,
        path = "/api/v1/payments",
        body = data,
        key = order_id,
      ) => {
        const digest =
          "sha-256=:" +
          createHash("sha256").update(body).digest("base64") +
          ":";
        const params =
          '("@method" "@target-uri" "content-type" "content-digest" "idempotency-key");created=' +
          Math.floor(Date.now() / 1000) +
          ';nonce="' +
          randomBytes(16).toString("hex") +
          '";alg="hmac-sha256";keyid="' +
          keyid +
          '"';
        const input = [
          '"@method": POST',
          '"@target-uri": ' + origin + path,
          '"content-type": application/json',
          '"content-digest": ' + digest,
          '"idempotency-key": ' + key,
          '"@signature-params": ' + params,
        ].join("\n");
        const signature = createHmac("sha256", Buffer.from(secret, "base64"))
          .update(input)
          .digest("base64");
        return page.request.post(gateway + path, {
          data: body,
          headers: {
            "Content-Type": "application/json",
            "Content-Digest": digest,
            "Idempotency-Key": key,
            "Signature-Input": "sig1=" + params,
            Signature: "sig1=:" + signature + ":",
            "X-Forwarded-For": forwarded,
          },
        });
      };
      const signedOrder = (id: string, signedPath = "/api/v1/orders/" + id) => {
        const params =
          '("@method" "@target-uri");created=' +
          Math.floor(Date.now() / 1000) +
          ';nonce="' +
          randomBytes(16).toString("hex") +
          '";alg="hmac-sha256";keyid="' +
          keyid +
          '"';
        const signature = createHmac("sha256", Buffer.from(secret, "base64"))
          .update(
            [
              '"@method": GET',
              '"@target-uri": ' + origin + signedPath,
              '"@signature-params": ' + params,
            ].join("\n"),
          )
          .digest("base64");
        return {
          path: "/api/v1/orders/" + id,
          headers: {
            "Signature-Input": "sig1=" + params,
            Signature: "sig1=:" + signature + ":",
          },
        };
      };
      const getOrder = ({ path, headers }: ReturnType<typeof signedOrder>) =>
        request.get(backend + path, {
          headers: { ...headers, "X-Forwarded-For": "192.0.2.7" },
        });
      const permitted = await signedPayment("192.0.2.7, 198.51.100.5");
      expect(permitted.status()).toBe(200);
      const { id: paymentId } = await permitted.json();
      expect(paymentId).toMatch(/^pay_[a-zA-Z0-9]{24}$/);
      const assign = (source: string, client_ip: string) =>
        signedPayment(
          source,
          backend,
          "/api/v1/addresses",
          JSON.stringify({
            id: paymentId,
            chain_id: 1,
            token: "ETH",
            client_ip,
          }),
          "ip-test",
        );
      expect((await assign("192.0.2.7", "203.0.113.7")).status()).toBe(200);
      expect((await assign("203.0.113.7", "192.0.2.7")).status()).toBe(403);
      expect(
        await (await assign("192.0.2.7", "192.0.2.7, 203.0.113.7")).json(),
      ).toEqual({ error: "INVALID_CLIENT_IP" });
      const denied = await signedPayment("198.51.100.5, 192.0.2.7");
      expect(denied.status()).toBe(403);
      expect(await denied.json()).toEqual({ error: "IP_NOT_ALLOWED" });
      expect((await signedPayment("192.0.2.7", origin)).status()).toBe(403);
      await post("/api/admin/v1/settings", { ip_allowlist: [] });
      expect((await signedPayment("198.51.100.5", origin)).status()).toBe(200);
      await post("/api/admin/v1/settings", { enabled: false });
      const disabled = await signedPayment("198.51.100.5", origin);
      expect(disabled.status()).toBe(403);
      expect(await disabled.json()).toEqual({ error: "APPLICATION_DISABLED" });
      await post("/api/admin/v1/settings", { enabled: true });
      expect((await signedPayment("198.51.100.5", origin)).status()).toBe(200);
      const signedPost = async (
        op: string,
        payload: object,
      ): Promise<Record<string, string>> => {
        const response = await signedPayment(
          "192.0.2.7",
          backend,
          "/api/v1/" + op,
          JSON.stringify(payload),
          randomBytes(12).toString("hex"),
        );
        expect(response.ok(), op).toBeTruthy();
        return response.json();
      };
      const invalidRedirect = await signedPayment(
        "192.0.2.7",
        backend,
        "/api/v1/payments",
        JSON.stringify({
          order_id: "bad-return",
          currency: "USD",
          amount: "10",
          redirect_url: "/relative",
        }),
        "bad-return",
      );
      expect(await invalidRedirect.json()).toEqual({
        error: "INVALID_REDIRECT_URL",
      });
      for (const expires_at of ["invalid", "2000-01-01T00:00:00Z"]) {
        const invalidExpiry = await signedPayment(
          "192.0.2.7",
          backend,
          "/api/v1/payments",
          JSON.stringify({
            order_id: "bad-expiry",
            currency: "USD",
            amount: "10",
            expires_at,
          }),
          "bad-expiry",
        );
        expect(await invalidExpiry.json()).toEqual({
          error: "INVALID_EXPIRES_AT",
        });
      }
      await test.step("Mined payments stay pending through confirmation 11 of 12", async () => {
        const payment = await permitted.json();
        const path = "/api/checkout/v1/" + payment.token;
        const { quote } = await post(path, { asset: "1-ETH" });
        const { tx } = await post("/api/admin/v1/simulate", {
          id: quote.id,
          amount: quote.due,
        });
        const status = async () => {
          const response = await getOrder(signedOrder(payment.id));
          expect(response.status()).toBe(200);
          return response.json();
        };
        expect(await status()).toMatchObject({
          id: payment.id,
          order_id,
          kind: "payment",
          currency: "USD",
          amount: "24.99",
          url: payment.url,
        });
        const once = signedOrder(payment.id);
        expect((await getOrder(once)).status()).toBe(200);
        expect((await getOrder(once)).status()).toBe(401);
        const missingId = "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za";
        const moved = signedOrder(payment.id, "/api/v1/orders/" + missingId);
        expect((await getOrder(moved)).status()).toBe(401);
        expect((await page.request.get(once.path)).status()).toBe(401);
        expect((await getOrder(signedOrder(missingId))).status()).toBe(404);
        await expect
          .poll(async () => (await status()).pending_transactions)
          .toMatchObject([
            { tx, chain_id: 1, confirmations: 1, required_confirmations: 12 },
          ]);
        expect(
          await post(path + "/transactions", { quote: quote.id, tx }),
        ).toMatchObject({ status: "pending" });
        expect(
          await signedPost("transactions", { id: payment.id, chain_id: 1, tx }),
        ).toMatchObject({ status: "pending", tx });
        const pendingQuote = await signedPost("addresses", {
          id: payment.id,
          chain_id: 1,
          token: "ETH",
        });
        expect(pendingQuote).toMatchObject({
          address: quote.address,
          amount_due: quote.due,
          amount_to_send: "0",
          other_pending: false,
        });
        expect(await status()).toMatchObject({
          assets: expect.arrayContaining([
            expect.objectContaining({ token: "ETH", chain_id: 1 }),
          ]),
          addresses: [{ slot: 1, address: quote.address }],
          address_limit: 3,
          mixed: true,
          tolerance: "0",
        });
        const host = await paymentWidget(payment.url);
        const embedded = host.frameLocator("iframe");
        await expect(host.locator('[data-confirming="true"]')).toHaveCount(1);
        await expect(
          embedded.getByText("Confirming Your Payment"),
        ).toBeVisible();
        await expect(embedded.locator(".qr")).toHaveCount(0);
        const checkoutPage = await page.context().newPage();
        await checkoutPage.route("https://shop.example/**", (route) =>
          route.fulfill({ body: "Receipt" }),
        );
        await checkoutPage.goto(payment.url);
        await expect(
          checkoutPage.getByText("Return to Default Application"),
        ).toHaveCount(0);
        await expect(checkoutPage.getByTitle(tx)).toBeVisible();
        const mine = (count: string) => anvil(1, "anvil_mine", [count]);
        await mine("0xa");
        await expect(checkoutPage.getByText("11 / 12")).toBeVisible();
        expect(await status()).toMatchObject({
          paid: "0",
          status: "open",
        });
        await mine("0x1");
        await expect
          .poll(status)
          .toMatchObject({ status: "paid", pending_transactions: [] });
        const back = checkoutPage.getByRole("button", {
          name: "Return to Default Application",
        });
        await expect(back).toBeVisible();
        await expect(
          checkoutPage.getByText(/Returning to Default Application in \ds/),
        ).toBeVisible();
        await expect(checkoutPage.getByTitle(tx)).toBeVisible();
        await expect(checkoutPage).toHaveURL(destination);
        await checkoutPage.goto(payment.url);
        await back.click();
        await expect(checkoutPage).toHaveURL(destination);
        await checkoutPage.close();
        await expect(host.locator('[data-status="paid"]')).toHaveCount(1);
        await expect(embedded.getByText("Payment Received")).toBeVisible();
        await expect(
          embedded.getByText("Return to Default Application"),
        ).toHaveCount(0);
        await host.getByText("Unmount").click();
        await expect(host.locator("iframe")).toHaveCount(0);
        await host.close();
        const history = async (id: string, query = "") => {
          const response = await getOrder(
            signedOrder(id + "/transactions" + query),
          );
          return { status: response.status(), body: await response.json() };
        };
        expect(await history(payment.id)).toMatchObject({
          status: 200,
          body: {
            transactions: [
              { tx, chain_id: 1, status: "confirmed", token: "ETH" },
            ],
            next: null,
          },
        });
        expect((await history(payment.id, "?cursor=x")).body).toEqual({
          error: "INVALID_CURSOR",
        });
        expect((await history(missingId)).status).toBe(404);
        const cancellable = await signedPost("payments", {
          order_id: "cancel-test",
          currency: "USD",
          amount: "20",
          tolerance: "0.01",
          mixed: false,
          payment_options: [{ chain_id: 1, token: "ETH" }],
        });
        const widgetPage = await paymentWidget(cancellable.url);
        const paymentFrame = widgetPage.frameLocator("iframe");
        const address = await signedPost("addresses", {
          id: cancellable.id,
          chain_id: 1,
          token: "ETH",
        });
        await expect(paymentFrame.locator(".address code")).toHaveText(
          address.address,
        );
        await expect(paymentFrame.locator(".due")).toContainText(
          address.amount_to_send,
        );
        await expect(paymentFrame.getByText("Simulate Payment")).toHaveCount(0);
        await expect
          .poll(() =>
            widgetPage
              .locator("iframe")
              .evaluate((frame) => frame.clientHeight),
          )
          .toBeGreaterThan(300);
        await widgetPage.setViewportSize({ width: 360, height: 800 });
        await expect
          .poll(() =>
            paymentFrame
              .locator("body")
              .evaluate((body) => body.scrollWidth <= body.clientWidth),
          )
          .toBe(true);
        const cancel = (id: string, key: string) =>
          signedPayment(
            "192.0.2.7",
            backend,
            "/api/v1/payment-cancellations",
            JSON.stringify({ id }),
            key,
          );
        expect((await cancel(payment.id, "cancel-paid")).status()).toBe(400);
        for (let attempt = 0; attempt < 2; attempt++) {
          expect(
            await (await cancel(cancellable.id, "retry-cancel")).json(),
          ).toEqual({ id: cancellable.id, status: "closed" });
        }
        await expect(widgetPage.locator('[data-status="closed"]')).toHaveCount(
          1,
        );
        await expect(paymentFrame.locator(".qr")).toHaveCount(0);
        await widgetPage.close();
        // Headless and embedded deposits share the same primary receiver.
        const invalidCurrency = await signedPayment(
          "127.0.0.1",
          origin,
          "/api/v1/deposits",
          JSON.stringify({ order_id: "own-page", currency: "USD" }),
          randomBytes(12).toString("hex"),
        );
        expect(await invalidCurrency.json()).toEqual({
          error: "INVALID_INPUT",
        });
        const account = await signedPost("deposits", {
          order_id: "own-page",
        });
        expect((await cancel(account.id, "cancel-deposit")).status()).toBe(404);
        const choice = { id: account.id, chain_id: 1, token: "ETH" };
        const assigned = await signedPost("addresses", choice);
        expect(assigned).toMatchObject({
          id: account.id,
          slot: 1,
          amount_due: null,
          rate_locked_until: null,
        });
        expect(Number(assigned.minimum)).toBeGreaterThan(0);
        expect(await signedPost("addresses", choice)).toEqual(assigned);
        expect(Object.keys(account)).toEqual(["id"]);
        const snapshot = await (await getOrder(signedOrder(account.id))).json();
        expect(snapshot).toMatchObject({
          kind: "deposit",
          currency: "USD",
          received: "0",
          credited: "0",
          credit_precision: 2,
          convert_other_tokens: true,
          pending_transactions: [],
        });
        for (const key of [
          "url",
          "amount",
          "paid",
          "mixed",
          "tolerance",
          "account_minimum",
        ])
          expect(snapshot).not.toHaveProperty(key);
        expect(snapshot.assets).toContainEqual(
          expect.objectContaining({ chain_id: 1, token: "ETH" }),
        );
        expect(assigned.remaining).toBe(assigned.minimum);
        const session = await signedPost("deposit-sessions", {
          id: account.id,
        });
        const token = new URL(session.url).hash.slice(1);
        const widget = await post("/api/widget/v1/deposit", {
          session: token,
          asset: "1-ETH",
        });
        expect(widget.quote.address).toBe(assigned.address);
        expect(widget.recent_transactions).toEqual([]);
        expect(widget).not.toHaveProperty("next");
        for (const suffix of ["", "/history", "/transactions"]) {
          const denied = await request.post(
            origin + "/api/checkout/v1/" + token + suffix,
            { data: {} },
          );
          expect(denied.status()).toBe(404);
        }
        const invalid = await request.post(origin + "/api/widget/v1/deposit", {
          data: { session: payment.token },
        });
        expect(invalid.status()).toBe(404);
        expect((await history(account.id)).body).toEqual({
          transactions: [],
          next: null,
        });
        // Subsequent single-block fixtures only mine on demand.
        for (const chain of [1, 56]) {
          await post("/api/admin/v1/rpc-confirmations", {
            chain,
            mode: "confirmations",
            depth: 1,
          });
        }
      });
      return {
        signedPost,
        readOrder: async (id: string) =>
          (await getOrder(signedOrder(id))).json(),
      };
    });

  await test.step("Login limits group IPv6 clients by /64", async () => {
    const login = (ip: string) =>
      page.request.post(backend + "/api/admin/v1/auth-login", {
        data: {},
        headers: { origin, "X-Forwarded-For": ip },
      });
    for (let i = 0; i < 20; i++) {
      expect((await login("2001:db8:1::1")).status()).toBe(400);
    }
    const limited = await login("2001:db8:1::2");
    expect(limited.status()).toBe(429);
    expect(Number(limited.headers()["retry-after"])).toBeGreaterThan(0);
    expect((await login("2001:db8:2::1")).status()).toBe(400);
  });

  await test.step("Only manually selected pairs override the market", async () => {
    expect(dashboard.config.mode).toBe("auto");
    expect(dashboard.rates).toEqual([]);
    const stablecoins = [
      "1-USDT",
      "1-USDC",
      "8453-USDC",
      "10-USDC.e",
      "9745-USDT0",
    ];
    for (const id of stablecoins)
      await post("/api/admin/v1/asset", { id, enabled: true });
    const usdOrder = async () => {
      const order = await post("/api/admin/v1/create", {
        amount: "100",
        fiat: "USD",
      });
      return "/api/checkout/v1/" + order.token;
    };
    const market = await usdOrder();
    for (const [asset, due] of [
      ["1-USDT", "100.2"],
      ["1-USDC", "99.9"],
      ["10-USDC.e", "99.9"],
      ["9745-USDT0", "100.2"],
    ]) {
      expect((await post(market, { asset })).quote).toMatchObject({
        due,
        source: "auto",
      });
    }
    await button("Exchange Rates").click();
    for (const coin of ["USDT", "USDC"]) {
      const row = page
        .getByRole("row")
        .filter({ has: page.getByRole("cell", { name: coin, exact: true }) });
      await row.getByText("Lock").click();
      await page.getByLabel("Asset Units per Fiat Unit").fill("1");
      await button("Save").click();
      await expect(row).toContainText(`1 USD = 1 ${coin}`);
    }
    const path = await usdOrder();
    const eth = (await post(path, { asset: "1-ETH" })).quote;
    expect(eth).toMatchObject({ due: "0.05", source: "auto" });
    expect(eth.locked_until).toBeTruthy();
    for (const asset of ["1-USDT", "1-USDC"]) {
      expect((await post(path, { asset })).quote).toMatchObject({
        due: "100",
        source: "fixed",
        locked_until: null,
      });
    }
    const usdc = page
      .getByRole("row")
      .filter({ has: page.getByRole("cell", { name: "USDC", exact: true }) });
    await usdc.getByText("Use Market Rate").click();
    await expect(usdc).toContainText("1 USD = 0.999 USDC");
    const next = await usdOrder();
    expect((await post(next, { asset: "1-USDC" })).quote).toMatchObject({
      due: "99.9",
      source: "auto",
    });
    expect((await post(next, { asset: "1-USDT" })).quote.source).toBe("fixed");
    expect((await post(path, { asset: "8453-USDC" })).quote.due).toBe("100");
    await button("Automatic").click();
    await page.getByRole("menuitem", { name: "Fixed" }).click();
    await page
      .getByRole("dialog")
      .getByRole("button", { name: "Switch", exact: true })
      .click();
    await expect(button("Fixed")).toBeVisible();
    for (const id of stablecoins)
      await post("/api/admin/v1/asset", { id, enabled: false });
    for (const coin of ["USDT", "USDC"])
      await post("/api/admin/v1/rate", { fiat: "USD", coin, rate: "1" });
  });

  const payment = await post("/api/admin/v1/create", {
    amount: "100",
    fiat: "USD",
  });
  const checkout = "/api/checkout/v1/" + payment.token;
  await page.goto(payment.url);
  await expect(button("Copy Address")).toBeVisible();
  const picker = page.locator(".funding-options");
  await expect(picker.getByText("ETH", { exact: true })).toBeVisible();
  await expect(picker.getByText("Ethereum", { exact: true })).toBeVisible();
  await expect(picker.getByRole("button")).toHaveCount(0);
  const original = await page.locator(".address code").innerText();
  for (const id of ["1-USDC", "8453-USDC", "8453-ETH"])
    await post("/api/admin/v1/asset", { id, enabled: true });
  await page.reload();
  await expect(picker.getByRole("button")).toHaveCount(4);
  await expect(button("USDC Ethereum")).toBeVisible();
  await expect(button("USDC Base")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Network" })).toHaveCount(0);
  await post("/api/admin/v1/asset", { id: "1-USDT", enabled: true });
  await page.reload();
  await expect(picker.getByRole("button")).toHaveCount(5);
  await expect(button("USDT Ethereum")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Network" })).toHaveCount(0);
  await post("/api/admin/v1/rate", { fiat: "USD", coin: "DAI", rate: "1" });
  for (const id of ["1-DAI", "8453-DAI"])
    await post("/api/admin/v1/asset", { id, enabled: true });
  await page.setViewportSize({ width: 500, height: 800 });
  await page.reload();
  await expect(button("USDC")).toBeVisible();
  await expect(button("Base")).toHaveCount(0);
  await button("ETH").click();
  await button("Base").click();
  await expect(page.locator(".address code")).toHaveText(original);
  await button("USDC").click();
  await expect(page.locator(".qr svg")).toHaveCount(0);
  await button("Base").click();
  await expect(page.locator(".details .notice")).toContainText(
    "Send only USDC on Base.",
  );
  await expect(page.locator(".recipient")).toHaveText("Recipient Address");
  await button("Ethereum").click();
  await expect(page.locator(".address code")).toHaveText(original);
  for (const id of ["1-DAI", "8453-DAI"])
    await post("/api/admin/v1/asset", { id, enabled: false });
  await page.setViewportSize({ width: 1280, height: 720 });
  await expect(picker.locator(".asset-grid.direct.compact")).toBeVisible();
  await test.step("A rejected address change keeps the current QR code", async () => {
    const path = "**/api/checkout/v1/" + payment.token;
    await page.route(path, (route) => {
      if (route.request().postDataJSON()?.slot !== 2) return route.continue();
      return route.fulfill({
        status: 429,
        headers: { "Retry-After": "60" },
        json: { error: "TOO_MANY_ADDRESSES" },
      });
    });
    await button("Change Address").click();
    await page.getByText("Add Address").click();
    await expect(
      page.getByText("Please wait before adding another address."),
    ).toBeVisible();
    await expect(page.locator(".qr title")).toHaveText(original);
    await expect(page.locator(".address code")).toHaveText(original);
    await page.unroute(path);
    await page.reload();
    await expect(page.locator(".address code")).toHaveText(original);
  });
  await button("Change Address").click();
  await page.getByText("Add Address").click();
  await expect(button("Copy Address")).toBeVisible();
  await expect(page.locator(".address code")).not.toHaveText(original);
  await expect(page.locator(".recipient")).toHaveText("Recipient Address 2");
  const second = await page.locator(".address code").innerText();
  await test.step("Payment slots share their cooldown and lifetime cap across clients", async () => {
    const add = (slot: number) =>
      request.post(backend + checkout, {
        data: { asset: "1-USDC", slot },
        headers: { "X-Forwarded-For": "198.51.100.31" },
      });
    const blocked = await add(3);
    expect(blocked.status()).toBe(429);
    expect(await blocked.json()).toEqual({ error: "TOO_MANY_ADDRESSES" });
    expect(Number(blocked.headers()["retry-after"])).toBeGreaterThan(0);
    expect(Number(blocked.headers()["retry-after"])).toBeLessThanOrEqual(600);
    expect(await (await add(4)).json()).toEqual({ error: "ADDRESS_LIMIT" });
    expect((await (await add(2)).json()).quote.address).toBe(second);
    await expect(page.locator(".address code")).toHaveText(second);
  });
  await page.reload();
  await expect(page.locator(".address code")).toHaveText(second);
  const first = (await post(checkout, { asset: "1-ETH" })).quote;
  await post("/api/admin/v1/rate", {
    fiat: "USD",
    coin: "ETH",
    rate: "0.0008",
  });
  expect((await post(checkout, { asset: "8453-ETH" })).quote.due).toEqual(
    "0.04",
  );
  const eth = await post("/api/admin/v1/simulate", {
    id: first.id,
    amount: "0.02",
  });
  await post(checkout + "/transactions", { quote: first.id, tx: eth.tx });
  const { quote } = await post(checkout, { asset: "1-USDC", slot: 2 });
  expect(quote.due).toEqual("50");
  const { tx } = await post("/api/admin/v1/simulate", {
    id: quote.id,
    amount: "12.3456",
  });
  await Promise.all(
    [1, 2, 3].map(() =>
      post(checkout + "/transactions", { tx, quote: quote.id }),
    ),
  );
  await button("Submit Transaction ID").click();
  await button("Network: Ethereum").click();
  await page.getByRole("menuitem", { name: "Base", exact: true }).click();
  await button("Network: Base").click();
  await page.getByRole("menuitem", { name: "Ethereum", exact: true }).click();
  await page.getByPlaceholder("0x…").fill(tx);
  await button("Submit").click();
  await expect(page.locator("[data-sonner-toast]")).toHaveText("Confirmed");
  const listed = page
    .locator(".payments li")
    .filter({ has: page.getByTitle(tx) });
  await expect(listed).toHaveCount(1);
  await expect(listed).toContainText("Confirmed");
  const other = (await post(checkout, { asset: "1-USDC", slot: 1 })).quote;
  const mismatch = await page.request.post(checkout + "/transactions", {
    data: { tx, quote: other.id },
  });
  expect(await mismatch.json()).toMatchObject({ error: "TX_MISMATCH" });
  expect((await post(checkout)).order.paid).toEqual("62.3456");
  await post("/api/admin/v1/simulate", { id: quote.id, amount: "40" });
  await expect
    .poll(async () => (await post(checkout)).order.paid)
    .toEqual("102.3456");
  await expect(page.locator(".checkout")).toContainText("102.34 USD");
  await post("/api/admin/v1/sweep", { id: quote.id });
  await expect
    .poll(async () =>
      (await post("/api/admin/v1/overview")).balances.some(
        (b: { id: string }) => b.id === quote.id,
      ),
    )
    .toBe(false);
  await test.step("A 10 USD order accepts 5 USDT on Ethereum and 5 USDC on Base without switching", async () => {
    const order = await post("/api/admin/v1/create", {
      amount: "10",
      fiat: "USD",
    });
    const path = "/api/checkout/v1/" + order.token;
    const { quote } = await post(path, { asset: "1-USDT" });
    await post("/api/admin/v1/simulate", { id: quote.id, amount: "5" });
    await expect
      .poll(async () => (await post(path, { asset: "1-USDT" })).quote.due)
      .toBe("5");
    expect(
      await signedPost("addresses", {
        id: order.id,
        chain_id: 1,
        token: "USDT",
      }),
    ).toMatchObject({
      amount_due: "5",
      amount_to_send: "5",
      other_pending: false,
    });
    const base = dashboard.assets.find(
      (asset: { id: string }) => asset.id === "8453-USDC",
    );
    await post("/api/admin/v1/rpc-confirmations", {
      chain: 8453,
      mode: "confirmations",
      depth: 2,
    });
    const tx = await send(base, quote.address, "5");
    await expect
      .poll(async () => (await post(path)).pending_transactions)
      .toMatchObject([
        {
          chain_id: 8453,
          token: "USDC",
          amount: "5",
          tx,
          confirmations: 1,
          required_confirmations: 2,
        },
      ]);
    expect((await post(path)).order).toMatchObject({
      paid: "5",
      status: "open",
    });
    expect(
      await signedPost("addresses", {
        id: order.id,
        chain_id: 1,
        token: "USDT",
      }),
    ).toMatchObject({
      amount_due: "5",
      amount_to_send: "5",
      other_pending: true,
    });
    await anvil(8453, "anvil_mine", ["0x1"]);
    await expect
      .poll(async () => (await post(path)).order)
      .toMatchObject({
        id: order.id,
        paid: "10",
        status: "paid",
      });
    expect(
      await post(path + "/transactions", { chain_id: 8453, tx }),
    ).toMatchObject({ status: "confirmed" });
    expect((await post(path)).order.paid).toBe("10");
    await post("/api/admin/v1/rpc-confirmations", {
      chain: 8453,
      mode: "confirmations",
      depth: 1,
    });
    const entries = (await post("/api/admin/v1/overview")).transfers.filter(
      (row: { order_id: string }) => row.order_id === order.id,
    );
    expect(entries).toHaveLength(2);
    expect(entries.map((row: { asset: string }) => row.asset).sort()).toEqual([
      "1-USDT",
      "8453-USDC",
    ]);
  });

  await test.step("Only the unpriced payment needs dashboard review", async () => {
    const order = await post("/api/admin/v1/create", {
      amount: "10",
      fiat: "ETH",
    });
    const path = "/api/checkout/v1/" + order.token;
    const { quote } = await post(path, { asset: "1-ETH" });
    const period = {
      start: new Date(Date.now() - 86400000).toISOString(),
      end: new Date(Date.now() + 3600000).toISOString(),
    };
    const reviewCount = async () =>
      (await post("/api/admin/v1/dashboard", period)).review;
    const before = await reviewCount();

    // Deploy a token outside the gateway's asset list.
    const artifact = new URL(
      "../../contracts/out/TestToken.sol/FeeTestToken.json",
      import.meta.url,
    );
    const { bytecode } = JSON.parse(readFileSync(artifact, "utf8"));
    const [from] = await anvil(1, "eth_accounts", []);
    const deploy = await anvil(1, "eth_sendTransaction", [
      { from, data: bytecode.object },
    ]);
    const { contractAddress } = await anvil(1, "eth_getTransactionReceipt", [
      deploy,
    ]);
    const unknown = await send(
      { chain: 1, contract: contractAddress, decimals: 6 },
      quote.address,
      "3",
    );
    const rejected = await page.request.post(path + "/transactions", {
      headers: { origin },
      data: { tx: unknown, chain_id: 1 },
    });
    expect(await rejected.json()).toEqual({ error: "TX_MISMATCH" });
    const reviews = async () =>
      (
        await post("/api/admin/v1/overview", {
          search_payments: true,
          filter: { id: order.id, status: "review" },
        })
      ).transfers;
    expect(await reviewCount()).toBe(before);
    for (const [id, reason] of [
      ["1-DAI", "asset_disabled"],
      ["1-USDS", "asset_disabled"],
      ["8453-USDC", "unpriced"],
    ]) {
      const asset = dashboard.assets.find((row: Asset) => row.id === id);
      const tx = await send(asset, quote.address, "3");
      await expect
        .poll(async () =>
          (await post("/api/admin/v1/overview")).transfers.find(
            (row: { tx: string }) => row.tx === tx,
          ),
        )
        .toMatchObject({
          status: "review",
          reason,
          amount: "3",
          order_id: order.id,
        });
      expect(
        await post(path + "/transactions", { tx, chain_id: asset.chain }),
      ).toMatchObject({ status: "review" });
      expect(await reviewCount()).toBe(
        before + (reason === "unpriced" ? 1 : 0),
      );
    }
    expect(await reviews()).toHaveLength(3);
    expect(
      (await reviews()).some((row: { tx: string }) => row.tx === unknown),
    ).toBe(false);
    expect((await post(path)).order.paid).toBe("0");
    const unpriced = (await reviews()).find(
      (row: { reason: string }) => row.reason === "unpriced",
    );
    const target = {
      id: order.id,
      chain: unpriced.chain,
      tx: unpriced.tx,
      idx: unpriced.idx,
    };
    const stale = await post("/api/admin/v1/review-preview", {
      ...target,
      rate: "1",
    });
    const changed = await page.request.post("/api/admin/v1/review-payment", {
      headers: { origin },
      data: { ...target, decision: "confirm", rate: "0.3", preview: stale },
    });
    expect(await changed.json()).toEqual({ error: "REVIEW_CHANGED" });
    expect(await reviews()).toHaveLength(3);
    await page.goto("/?page=payments&status=attention&id=" + order.id);
    await expect(page.locator("tbody tr")).toHaveCount(1);
    await button("Review Payment").click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("Awaiting Rate");
    await expect(button("Confirm Credit")).toBeDisabled();
    await dialog.getByRole("textbox", { name: "Rate" }).fill("0.3");
    await expect(button("Confirm Credit")).toBeEnabled();
    await expect(dialog).toContainText("10 ETH");
    await page.setViewportSize({ width: 360, height: 800 });
    await expect
      .poll(() => dialog.evaluate((el) => el.scrollWidth - el.clientWidth))
      .toBe(0);
    expect((await post(path)).order.paid).toBe("0");
    const response = page.waitForResponse("**/api/admin/v1/review-payment");
    await button("Confirm Credit").click();
    const submitted = await response;
    expect(await submitted.json()).toMatchObject({
      preview: { outcome: "payment.paid", rate: "0.3" },
    });
    await expect(dialog).toHaveCount(0);
    await expect(page.locator("tbody tr")).toHaveCount(0);
    const replay = await page.request.post("/api/admin/v1/review-payment", {
      headers: { origin },
      data: submitted.request().postDataJSON(),
    });
    expect(await replay.json()).toEqual({ error: "REVIEW_RESOLVED" });
    expect((await post(path)).order).toMatchObject({
      paid: "10",
      status: "paid",
    });
    expect(await reviewCount()).toBe(before);
    const history = (await post(path + "/history")).transactions;
    expect(history).toHaveLength(3);
    expect(history).toContainEqual(
      expect.objectContaining({
        tx: target.tx,
        status: "confirmed",
        value: "10",
        reason: null,
      }),
    );
    expect(
      await post(path + "/transactions", {
        tx: target.tx,
        chain_id: target.chain,
      }),
    ).toMatchObject({ status: "confirmed" });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("/?page=payments&status=confirmed&id=" + order.id);
    await button("Review Details").click();
    await expect(dialog).toContainText("Reviewed By");
    await expect(dialog).toContainText("0.3 USDC");
    await page.keyboard.press("Escape");
    await page.goto("/?page=payments&status=review&id=" + order.id);
    await page
      .locator("tbody tr")
      .filter({ hasText: "DAI" })
      .getByRole("button", { name: "Review Payment" })
      .click();
    await expect(button("Confirm Credit")).toHaveCount(0);
    await button("Ignore").click();
    await button("Confirm Ignore").click();
    await expect(dialog).toHaveCount(0);
    await expect(page.locator("tbody tr")).toHaveCount(1);
    await page.goto("/?page=payments&status=ignored&id=" + order.id);
    await expect(page.locator("tbody .badge")).toHaveText("Ignored");
    expect((await post(path)).order.paid).toBe("10");
  });

  await test.step("Direct ETH deposits and full-balance sweeps on both chains", async () => {
    await post("/api/admin/v1/settings", {
      deposit_currency: "ETH",
      deposit_precision: 18,
      deposit_convert: false,
    });
    for (const id of ["1-ETH", "8453-ETH"])
      await post("/api/admin/v1/asset-minimum", { id, amount: "0.01" });
    const native = await post("/api/admin/v1/create", { kind: "deposit" });
    const details = (data?: object) => depositDetails(native.id, data);
    const destinations = await post("/api/admin/v1/destinations", { chain: 1 });
    expect(destinations).toHaveLength(2);
    const [first, second] = destinations;
    for (const [asset, chain] of [
      ["1-ETH", 1],
      ["8453-ETH", 8453],
    ] as const) {
      // Base receives ETH before the payer has ever selected that network.
      let earlyTx: string | undefined;
      const earlyAmount = 1_000_000_000_000_000n;
      if (asset === "8453-ETH") {
        const [from] = await anvil(chain, "eth_accounts", []);
        const { slots } = await details();
        earlyTx = await anvil(chain, "eth_sendTransaction", [
          {
            from,
            to: slots[0].address,
            value: "0x" + earlyAmount.toString(16),
          },
        ]);
        expect(
          await anvil(chain, "eth_getTransactionReceipt", [earlyTx]),
        ).toMatchObject({ status: "0x1" });
      }
      if (earlyTx) {
        await expect
          .poll(async () => (await details()).order.paid)
          .toBe("0.006");
      }
      const { quote } = await details({ asset });
      if (earlyTx) {
        expect(
          await signedPost("transactions", {
            id: native.id,
            chain_id: 8453,
            tx: earlyTx,
          }),
        ).toMatchObject({ status: "confirmed" });
        expect((await details()).order).toMatchObject({
          paid: "0.006",
          credited: "0",
        });
      }
      const balance = async (address: string) =>
        BigInt(await anvil(chain, "eth_getBalance", [address, "latest"]));
      const initial = (await balance(first)) + (await balance(second));
      await post("/api/admin/v1/simulate", { id: quote.id, amount: "0.005" });
      const pending = async () =>
        (await post("/api/admin/v1/overview")).balances.find(
          (item: { id: string }) => item.id === quote.id,
        )?.balance;
      await expect.poll(pending).toEqual(earlyTx ? "0.006" : "0.005");
      const amount = 5_000_000_000_000_000n + (earlyTx ? earlyAmount : 0n);
      expect(await balance(quote.address)).toBe(amount);
      await post("/api/admin/v1/sweep", { id: quote.id });
      await expect.poll(pending).toBeUndefined();
      expect(await balance(quote.address)).toBe(0n);
      expect((await balance(first)) + (await balance(second))).toBe(
        initial + amount,
      );
    }
    expect((await details()).order.credited).toBe("0");
    expect((await details({ asset: "1-ETH" })).quote.remaining).toBe("0.005");
    expect((await details({ asset: "8453-ETH" })).quote.remaining).toBe(
      "0.004",
    );

    // Hot wallets refresh bypasses the Redis cache and returns the same wallets.
    expect(
      await post("/api/admin/v1/destinations", { chain: 1, refresh: true }),
    ).toEqual(destinations);

    // Batch manual sweep validates payloads and sweeps multiple balances across chains.
    const batchQuotes = [
      (await details({ asset: "1-ETH" })).quote,
      (await details({ asset: "8453-ETH" })).quote,
    ];
    for (const invalid of [
      {},
      { ids: [] },
      { ids: ["invalid"] },
      { id: batchQuotes[0].id, ids: [batchQuotes[0].id] },
    ]) {
      await expect(post("/api/admin/v1/sweep", invalid)).rejects.toThrow(
        "INVALID_INPUT",
      );
    }
    for (const quote of batchQuotes) {
      await post("/api/admin/v1/simulate", { id: quote.id, amount: "0.001" });
    }
    await expect
      .poll(async () => {
        const balances = (await post("/api/admin/v1/overview")).balances;
        return batchQuotes.every((q) =>
          balances.some((item: { id: string }) => item.id === q.id),
        );
      })
      .toBe(true);

    await page.getByRole("button", { name: "Sweeps" }).click();
    await expect(
      page.getByRole("button", { name: "Refresh", exact: true }),
    ).toBeVisible();
    await expect(
      page.getByRole("columnheader", { name: "Order", exact: true }),
    ).toHaveCount(0);
    await page
      .getByRole("checkbox", { name: "Select All Visible Balances" })
      .check();
    await page.getByRole("button", { name: /^Sweep \(\d+\)$/ }).click();
    await expect
      .poll(async () => {
        const balances = (await post("/api/admin/v1/overview")).balances;
        return batchQuotes.every(
          (q) => !balances.some((item: { id: string }) => item.id === q.id),
        );
      })
      .toBe(true);
  });

  await test.step("Shared CREATE2 address and per-chain balances for every preset", async () => {
    const assets: Asset[] = dashboard.assets;
    expect(
      [...new Set(assets.map((a) => a.chain))].sort((a, b) => a - b),
    ).toEqual([
      1, 10, 25, 56, 100, 130, 137, 143, 146, 196, 204, 480, 1329, 5000, 8453,
      9745, 42161, 42220, 43114, 57073, 59144, 80094, 534352,
    ]);
    for (const asset of assets) {
      expect(asset.connected, asset.id).toBe(true);
      const reply = await page.request.post(
        `http://localhost:${apiPort}/api/admin/v1/asset`,
        {
          data: { id: asset.id, enabled: true },
          headers: { origin, "X-Forwarded-For": "203.0.113.41" },
        },
      );
      if (!reply.ok()) throw new Error(await reply.text());
    }
    const payment = await post("/api/admin/v1/create", {
      amount: "100000000",
      fiat: "USD",
      mixed: true,
    });
    const path = "/api/checkout/v1/" + payment.token;
    await page.goto(payment.url);
    await button("USDC").click();
    await button("BNB Smart Chain").click();
    await expect(button("Copy Address")).toBeVisible();
    const receiver = await page.locator(".address code").innerText();
    // Stop live checkout refreshes during the bulk API fixture.
    await page.goto("about:blank");
    const expected: Record<string, string> = {};
    const { rates } = await post("/api/admin/v1/overview");
    for (const asset of assets) {
      const { rate } = rates.find(
        (r: { fiat: string; coin: string }) =>
          r.fiat === "USD" && r.coin === asset.symbol,
      );
      // Each actual chain pays the same address without selecting a new option.
      const amount =
        asset.id === "56-USDC"
          ? "6.123456789012345678"
          : String(Math.max(40, Math.ceil(6 * Number(rate))));
      const tx = await send(asset, receiver, amount);
      if (asset.id === "56-USDC") {
        const { quote } = await post(path, { asset: asset.id });
        expect(quote.address).toBe(receiver);
        await post(path + "/transactions", { quote: quote.id, tx });
      }
      expected[asset.id] = amount;
    }
    await expect
      .poll(
        async () => {
          const confirmed: Record<string, string> = {};
          let cursor = "";
          do {
            const reply = await post("/api/admin/v1/overview", {
              sections: ["payments"],
              search_payments: true,
              filter: { id: payment.id, status: "confirmed" },
              cursor,
            });
            for (const row of reply.transfers) {
              confirmed[row.asset] = row.amount;
            }
            cursor = reply.next ?? "";
          } while (cursor);
          return confirmed;
        },
        { timeout: 15000 },
      )
      .toEqual(expected);
    const { balances } = await post("/api/admin/v1/overview", {
      sections: ["balances"],
    });
    const ownBalances = balances.filter(
      (b: { order_id: string }) => b.order_id === payment.id,
    );
    expect(ownBalances.length).toBeGreaterThan(0);
    for (const b of ownBalances) {
      expect(b.balance).toBe(expected[b.asset]);
    }
  });

  await test.step("Dashboard totals use confirmed transfers across all networks", async () => {
    const now = Date.now();
    const summary = await post("/api/admin/v1/dashboard", {
      start: new Date(now - 86400000).toISOString(),
      end: new Date(now + 60000).toISOString(),
      timezone: "Asia/Shanghai",
      group: "network",
    });
    expect(summary.distribution).toHaveLength(devnets.length);
    expect(summary.networks).toHaveLength(devnets.length);
    expect(
      summary.networks.every((n: { head: number | null }) => n.head !== null),
    ).toBe(true);
    expect(Number(summary.current.volume)).toBeGreaterThan(0);
    expect(summary.current.missing).toBe(0);
    expect(summary.current.paid).toBeGreaterThan(0);
    expect(summary.recent.length).toBeGreaterThan(0);
    expect(
      summary.series.some((b: { volume: string }) => Number(b.volume) > 0),
    ).toBe(true);
    await page.goto("/");
    await expect(
      page.getByRole("heading", { name: "Recent Orders" }),
    ).toBeVisible();
    await page.setViewportSize({ width: 360, height: 800 });
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth))
      .toBeLessThanOrEqual(360);
    await page.setViewportSize({ width: 1440, height: 900 });
  });
  await test.step("Lists page, filter and link to each other", async () => {
    type Payment = {
      chain: number;
      tx: string;
      idx: number;
      contract?: string;
      observed: string;
      order_id: string;
      status: string;
    };
    const payments: Payment[] = [];
    let cursor = "";
    do {
      const reply = await post("/api/admin/v1/overview", {
        search_payments: true,
        cursor,
      });
      expect(reply.transfers.length).toBeLessThanOrEqual(50);
      payments.push(...reply.transfers);
      cursor = reply.next ?? "";
    } while (cursor);
    expect(payments.length).toBeGreaterThan(50);
    const keys = payments.map((p) =>
      [p.contract ?? "", p.chain, p.tx, p.idx].join(":"),
    );
    expect(new Set(keys).size).toBe(keys.length);
    const times = payments.map((p) => Date.parse(p.observed));
    expect(times).toEqual(times.toSorted((a, b) => b - a));

    // One order holds more payments than a page, so pick the one with the fewest.
    const counts = new Map<string, number>();
    for (const { order_id } of payments)
      if (order_id.startsWith("pay"))
        counts.set(order_id, (counts.get(order_id) ?? 0) + 1);
    const [[id, count]] = [...counts].sort(([, a], [, b]) => a - b);
    const own = await post("/api/admin/v1/overview", {
      search_payments: true,
      filter: { id },
    });
    expect(own.transfers).toHaveLength(count);
    for (const [path, data] of [
      ["overview", { filter: { status: "unknown" } }],
      ["webhooks", { state: "unknown" }],
    ] as const) {
      const reply = await page.request.post("/api/admin/v1/" + path, {
        headers: { origin },
        data,
      });
      expect(await reply.json()).toEqual({ error: "INVALID_INPUT" });
    }

    await page.goto("/?page=payments");
    await button("Next").click();
    await expect(page).toHaveURL(/p=2/);
    await button("Previous").click();
    await expect(page).not.toHaveURL(/p=/);
    await page.getByRole("tab", { name: /^Review/ }).click();
    await expect(page).toHaveURL(/status=review/);
    await page.reload();
    await expect(page.getByRole("tab", { name: /^Review/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    const statuses = page.locator("tbody .badge");
    await expect(statuses.first()).toHaveText("Review");
    await expect(statuses.filter({ hasNotText: "Review" })).toHaveCount(0);

    // An order and its payments open each other.
    await page.goto("/?page=payments&id=" + id);
    await button(id).first().click();
    await expect(page).toHaveURL("/?page=orders&id=" + id);
    await expect(page.locator("tbody tr")).toHaveCount(1);
    await page.locator("tbody [aria-haspopup=menu]").click();
    await page.getByRole("menuitem", { name: "View Payments" }).click();
    await expect(page).toHaveURL("/?page=payments&id=" + id);
    // Clearing the order keeps the status.
    await page.goto("/?page=payments&status=confirmed&id=" + id);
    await page.getByTitle("Clear Filter").click();
    await expect(page).toHaveURL("/?page=payments&status=confirmed");
    // A status from another list is ignored.
    await page.goto("/?page=orders&status=review");
    await expect(page.getByRole("tab", { name: /^All/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // The selected network survives a reload, and Back returns to the list.
    // Links from before the page was renamed still open it.
    await page.goto("/?page=rpc");
    await expect(button("Networks")).toHaveAttribute("aria-current", "page");
    await page.goto("/?page=networks");
    await page.getByRole("button", { name: /BNB Smart Chain/ }).click();
    await expect(page).toHaveURL("/?page=networks&chain=56");
    await page.reload();
    await expect(button("Add")).toBeVisible();
    await page.goBack();
    await expect(page).toHaveURL("/?page=networks");
    await expect(
      page.getByRole("button", { name: /BNB Smart Chain/ }),
    ).toBeVisible();

    // Phones show every row action without sideways scrolling.
    await page.setViewportSize({ width: 390, height: 900 });
    const list = page.getByRole("region", { name: "Networks" });
    await expect(list.getByRole("switch").first()).toBeInViewport({ ratio: 1 });
    await expect(button("Add")).toBeHidden();
    await list.getByRole("button", { name: /BNB Smart Chain/ }).click();
    await expect(button("Add")).toBeInViewport({ ratio: 1 });
    await expect(list).toBeHidden();
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth),
    ).toBeLessThanOrEqual(390);
    await button("All Networks").click();
    await expect(list).toBeVisible();
    await page.goto("/?page=networks&chain=56&tab=assets");
    const accepted = page.locator("tbody").getByRole("switch").first();
    await accepted.scrollIntoViewIfNeeded();
    await expect(accepted).toBeInViewport({ ratio: 1 });
    await page.setViewportSize({ width: 1440, height: 900 });

    // Old links to the Assets page open the tab, which lists one network.
    await page.goto("/?page=assets");
    await expect(page.getByRole("tab", { name: "Assets" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await page
      .getByRole("region", { name: "Networks" })
      .getByRole("button", { name: /BNB Smart Chain/ })
      .click();
    await expect(page).toHaveURL("/?page=networks&tab=assets&chain=56");
    await button("Add").click();
    await expect(page.getByRole("dialog", { name: "Add Asset" })).toContainText(
      "BNB Smart Chain",
    );
    await page.keyboard.press("Escape");

    // Overview alerts open the list or network that needs attention.
    await page.route("**/api/admin/v1/dashboard", async (route) => {
      const response = await route.fetch();
      const summary = await response.json();
      expect(summary.failed_webhooks).toEqual(expect.any(Number));
      summary.failed_webhooks = 2;
      Object.assign(
        summary.networks.find((n: { chain: number }) => n.chain === 56),
        { success: 0, failure: 3 },
      );
      await route.fulfill({ response, json: summary });
    });
    await page.goto("/");
    const failing = page.getByRole("button", { name: /BNB Smart Chain.*Down/ });
    await expect(failing).toBeVisible();
    await page.getByRole("button", { name: "Undelivered Webhooks: 2" }).click();
    const deliveries = page.getByRole("dialog", { name: "Webhook Deliveries" });
    await expect(
      deliveries.getByRole("button", { name: "Status: Attempts Exhausted" }),
    ).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(deliveries).toBeHidden();
    await failing.click();
    await expect(page).toHaveURL("/?page=networks&chain=56");
    await page.unroute("**/api/admin/v1/dashboard");
  });
  await test.step("Webhooks are sent again from an account or a payment", async () => {
    const searches: string[] = [];
    let state = "dead";
    let resent = "";
    await page.route("**/api/admin/v1/webhooks", async (route) => {
      searches.push(route.request().postDataJSON().search);
      await route.fulfill({
        json: {
          deliveries: ["evt_first", "evt_second"].map((id) => ({
            id,
            kind: "deposit.confirmed",
            order: null,
            tx: null,
            amount: "6",
            token: "USDC",
            state: id === "evt_second" ? state : "succeeded",
            due: null,
            history: null,
          })),
          next: null,
        },
      });
    });
    await page.route("**/api/admin/v1/retry-webhook", async (route) => {
      resent = route.request().postDataJSON().id;
      state = "pending";
      await route.fulfill({ json: { ok: true } });
    });
    const dialog = page.getByRole("dialog", { name: "Webhook Deliveries" });
    await page.goto("/?page=deposits");
    await button("More").first().click();
    await page.getByRole("menuitem", { name: "Webhook Deliveries" }).click();
    // A deposit account lists one webhook for each transfer.
    const event = dialog
      .getByRole("listitem")
      .filter({ hasText: "evt_second" });
    await expect(event).toContainText("Attempts Exhausted");
    await event.getByRole("button", { name: "Resend" }).click();
    await expect(event).toContainText("Queued");
    await expect(event.getByRole("button", { name: "Resend" })).toBeHidden();
    expect(resent).toBe("evt_second");
    expect(searches[0]).toMatch(/^dep_/);
    await page.keyboard.press("Escape");
    await page.goto("/?page=payments");
    await button("Webhook Deliveries").first().click();
    await expect(event).toBeVisible();
    expect(searches.at(-1)).toMatch(/^0x[0-9a-f]{64}$/);
    await page.keyboard.press("Escape");
    await page.unroute("**/api/admin/v1/webhooks");
    await page.unroute("**/api/admin/v1/retry-webhook");
  });
  await test.step("Owners manage networks and endpoints", async () => {
    // Keep the API assertions separate from the browser's request budget.
    const headers = { origin, "X-Forwarded-For": "203.0.113.42" };
    const networks = `http://localhost:${apiPort}/api/admin/v1/networks`;
    const path = networks + "/56";
    const setting = async () =>
      (await (await page.request.get(networks, { headers })).json()).find(
        (n: { chain: number }) => n.chain === 56,
      );
    const offered = async () =>
      (
        await (
          await request.get(backend + "/api/v1/assets", { headers })
        ).json()
      ).some((a: { chain_id: number }) => a.chain_id === 56);
    expect(await offered()).toBe(true);
    await page.goto("/?page=networks&chain=56&tab=settings");
    await page.getByLabel("Display Name").fill("Main BSC");
    await page.getByLabel("Scan Interval (ms)").fill("1500");
    await page
      .locator(".network-settings section")
      .filter({ has: page.getByRole("heading", { name: "General" }) })
      .getByRole("button", { name: "Save" })
      .click();
    await expect(page.getByRole("heading", { name: "Main BSC" })).toBeVisible();
    expect(await setting()).toMatchObject({
      display_name: "Main BSC",
      poll_interval_ms: 1500,
      accepting: true,
    });
    for (const data of [
      { poll_interval_ms: 10 },
      { mode: "safe" },
      { accepting: true, disabled: true },
      { disabled: true },
      {},
    ])
      expect((await page.request.patch(path, { headers, data })).status()).toBe(
        400,
      );

    // Turning a network off asks first, and only stops new payments.
    const accept = page.getByRole("switch", {
      name: "Enabled Main BSC",
    });
    await accept.click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    expect((await setting()).accepting).toBe(true);
    await accept.click();
    await dialog
      .getByRole("button", { name: "Pause Payments", exact: true })
      .click();
    await expect(accept).not.toBeChecked();
    expect(await setting()).toMatchObject({
      accepting: false,
      disabled: false,
    });
    await expect(
      page.getByText("This network takes no new payments.", {
        exact: false,
      }),
    ).toBeVisible();
    expect(await offered()).toBe(false);
    const status = page.getByRole("button", { name: /^Network Status: / });
    await status.click();
    await page.getByRole("menuitem", { name: "Disabled", exact: true }).click();
    await dialog.getByRole("button", { name: "Disable", exact: true }).click();
    await expect(status).toHaveText("Disabled");
    expect(await setting()).toMatchObject({ accepting: false, disabled: true });
    await expect(
      page.getByRole("switch", { name: "Monitoring", exact: true }),
    ).toBeDisabled();
    expect(await offered()).toBe(false);
    const disabledOverview = await post("/api/admin/v1/overview");
    expect(disabledOverview.active_networks).not.toContain(56);
    await expect(
      post("/api/admin/v1/destinations", { chain: 56 }),
    ).rejects.toThrow("INVALID_CHAIN");
    await page.reload();
    await expect(status).toHaveText("Disabled");
    await accept.click();
    await expect(accept).toBeChecked();
    expect(await offered()).toBe(true);
    await expect
      .poll(async () =>
        (await post("/api/admin/v1/overview")).active_networks.includes(56),
      )
      .toBe(true);
    await page.request.patch(path, {
      headers,
      data: { display_name: null, poll_interval_ms: null },
    });

    // A blocked host cannot be added.
    await page.goto("/?page=networks&chain=56");
    await button("Host Blocklist").click();
    const hosts = page.getByLabel("Hosts, one per line");
    const before = await hosts.inputValue();
    expect(before).toContain("flashbots");
    await hosts.fill(before + "\nblocked.example");
    await button("Save").click();
    await expect(dialog).toBeHidden();
    const urls = "https://rpc.blocked.example";
    await expect(
      post("/api/admin/v1/rpc-save", { chain: 56, urls }),
    ).rejects.toThrow("RPC_HOST_BLOCKED");
    await post("/api/admin/v1/rpc-blocklist", { hosts: before.split("\n") });

    // Local networks have no public deployment, so the gateway refuses payment
    // roles here. The page is checked against replies from a live one.
    const { nodes } = await post("/api/admin/v1/rpc-nodes");
    const node = nodes.find(
      (n: { chain: number; url: string }) =>
        n.chain === 56 && n.url.startsWith("https:"),
    );
    const fastnode = nodes.find(
      (n: { chain: number; url: string }) =>
        n.chain === 56 && n.url === "https://public-bsc-mainnet.fastnode.io",
    );
    const websocket = nodes.find(
      (n: { chain: number; url: string }) =>
        n.chain === 56 && n.url === "wss://bsc-rpc.publicnode.com",
    );
    await expect(
      post("/api/admin/v1/rpc-role", { chain: 56, id: node.id, role: "live" }),
    ).rejects.toThrow("RPC_ROLE_UNSUPPORTED");
    let role = "monitor";
    let wsRole = "monitor";
    await page.route("**/api/admin/v1/rpc-nodes", async (route) => {
      const response = await route.fetch();
      const json = await response.json();
      const network = json.networks.find(
        (n: { chain: number }) => n.chain === 56,
      );
      network.live_roles = true;
      network.monitoring = false;
      for (const item of json.nodes) {
        if (item.chain === 56) item.health = "untested";
      }
      Object.assign(
        json.nodes.find((n: { id: number }) => n.id === fastnode.id),
        {
          deployed: true,
          automatic: true,
          role: "live",
          health: "healthy",
          latency: 123,
        },
      );
      Object.assign(
        json.nodes.find((n: { id: number }) => n.id === node.id),
        {
          role,
          provider_in_use: true,
        },
      );
      json.nodes.find((n: { id: number }) => n.id === websocket.id).role =
        wsRole;
      await route.fulfill({ response, json });
    });
    let refused = false;
    await page.route("**/api/admin/v1/rpc-role", (route) => {
      if (!refused) {
        refused = true;
        return route.fulfill({
          status: 400,
          json: { error: "RPC_ADMISSION_FAILED" },
        });
      }
      const data = route.request().postDataJSON();
      if (data.id === websocket.id) wsRole = data.role;
      else role = data.role;
      return route.fulfill({ json: { count: 1 } });
    });
    await page.reload();
    const search = page.getByLabel("Provider or URL");
    const results = page.locator("tbody tr");
    const checked = page
      .getByRole("region", { name: "Networks" })
      .locator('button[aria-current="true"]')
      .getByTitle("Healthy / checked payment and fallback endpoints");
    await expect(checked).toHaveText("1 / 1");
    await button("Role: Role").click();
    await page.getByRole("menuitem", { name: "Payments", exact: true }).click();
    await search.fill(fastnode.url);
    await expect(results).toHaveCount(1);
    await expect(results).toContainText("123 ms");
    await expect(results).toContainText("Healthy");
    await expect(results).toContainText("Built-in");
    await expect(results.getByRole("switch")).toBeChecked();
    await expect(
      results.getByRole("button", { name: "Role: Payments" }),
    ).toBeEnabled();
    await expect(button("Test (1)")).toBeEnabled();
    await page
      .locator(".toolbar")
      .getByRole("button", { name: "Role: Payments" })
      .click();
    await page.getByRole("menuitem", { name: "Role", exact: true }).click();
    await expect(results).toHaveCount(1);
    await search.fill(node.url);
    const row = page.locator("tbody tr").filter({
      has: page.getByRole("checkbox", { name: node.url, exact: true }),
    });
    await expect(row.getByText("Monitoring Only")).toBeVisible();
    const choose = async (label: string) => {
      await row.getByRole("button", { name: /^Role: / }).click();
      await page.getByRole("menuitem", { name: label, exact: true }).click();
    };
    await choose("Payments");
    await expect(
      page.getByText("does not return the RillPay contracts", { exact: false }),
    ).toBeVisible();
    await expect(row.getByText("Monitoring Only")).toBeVisible();
    await choose("Payments");
    await expect(row.locator("[data-role=live]")).toBeVisible();
    await choose("Fallback");
    await expect(row.locator("[data-role=fallback]")).toBeVisible();
    await expect(row.getByRole("switch")).toBeEnabled();
    await search.fill(websocket.url);
    await results
      .getByRole("button", { name: "Role: Monitoring Only" })
      .click();
    await expect(page.getByRole("menuitem")).toHaveText([
      "Real-time Subscription",
      "Monitoring Only",
    ]);
    await page
      .getByRole("menuitem", { name: "Real-time Subscription" })
      .click();
    await expect(results.locator("[data-role=subscribe]")).toBeVisible();
    await results
      .getByRole("button", { name: "Role: Real-time Subscription" })
      .click();
    await page.getByRole("menuitem", { name: "Monitoring Only" }).click();
    await expect(results.locator("[data-role=monitor]")).toBeVisible();
    await button("Add").click();
    const address = dialog.locator("textarea");
    await address.fill("wss://rpc.example.com");
    await dialog.getByRole("button", { name: "Role: Monitoring Only" }).click();
    await page
      .getByRole("menuitem", { name: "Real-time Subscription" })
      .click();
    await address.fill("https://rpc.example.com");
    await expect(dialog.locator('input[name="role"]')).toHaveValue("monitor");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await page.unroute("**/api/admin/v1/rpc-role");
    await page.unroute("**/api/admin/v1/rpc-nodes");
  });
  await page.goto("about:blank");
  await post("/api/admin/v1/settings", {
    deposit_currency: "USDC",
    deposit_precision: 6,
    deposit_convert: false,
  });
  for (const id of ["1-USDC", "8453-USDC"])
    await post("/api/admin/v1/asset-minimum", { id, amount: "10" });
  const deposit = await post("/api/admin/v1/create", { kind: "deposit" });
  const details = (data?: object) => depositDetails(deposit.id, data);
  const a = (await details({ asset: "1-USDC", slot: 1 })).quote;
  const b = (await details({ asset: "8453-USDC", slot: 2 })).quote;
  await post("/api/admin/v1/simulate", { id: b.id, amount: "3" });
  await post("/api/admin/v1/rpc-confirmations", {
    chain: 1,
    mode: "confirmations",
    depth: 3,
  });
  const { tx: depositTx } = await post("/api/admin/v1/simulate", {
    id: a.id,
    amount: "2",
  });
  await expect
    .poll(async () => (await details()).pending_transactions)
    .toContainEqual(
      expect.objectContaining({
        tx: depositTx,
        confirmations: 1,
        required_confirmations: 3,
      }),
    );
  const progressSession = await signedPost("deposit-sessions", {
    id: deposit.id,
  });
  await page.goto(backend + "/health");
  await page.setContent(
    `<iframe width="360" src="${progressSession.url}"></iframe>`,
  );
  const progressFrame = page.frameLocator("iframe");
  await expect(progressFrame.getByTitle(depositTx)).toBeVisible();
  await expect(progressFrame.getByText("1 / 3")).toBeVisible();
  await anvil(1, "anvil_mine", ["0x1"]);
  await expect(progressFrame.getByText("2 / 3")).toBeVisible();
  await anvil(1, "anvil_mine", ["0x1"]);
  await expect(progressFrame.getByRole("progressbar")).toHaveCount(0);
  await progressFrame.getByRole("button", { name: /Ethereum/ }).click();
  await expect(
    progressFrame.locator(".details .minimum-progress [role=status]"),
  ).toContainText("2 USDC");
  await progressFrame.getByRole("button", { name: "Change Address" }).click();
  await progressFrame.getByRole("menuitem", { name: /Address 2/ }).click();
  await expect(progressFrame.locator(".address code")).toHaveText(b.address);
  await expect(
    progressFrame.locator(".details .minimum-progress [role=status]"),
  ).toHaveCount(0);
  await progressFrame.getByRole("button", { name: /Base/ }).click();
  await expect(
    progressFrame.locator(".details .minimum-progress [role=status]"),
  ).toContainText("3 USDC");
  await post("/api/admin/v1/rpc-confirmations", {
    chain: 1,
    mode: "confirmations",
    depth: 1,
  });
  await expect.poll(async () => (await details()).order.paid).toEqual("5");
  expect((await details()).order.credited).toEqual("0");
  await post("/api/admin/v1/simulate", { id: a.id, amount: "6" });
  await expect.poll(async () => (await details()).order.paid).toEqual("11");
  expect((await details()).order.credited).toEqual("0");
  expect((await details({ asset: "1-USDC" })).quote.remaining).toBe("2");
  await post("/api/admin/v1/simulate", { id: a.id, amount: "2" });
  await expect.poll(async () => (await details()).order.credited).toEqual("10");
  await page.reload();
  await page.setContent(
    `<iframe width="360" src="${progressSession.url}"></iframe>`,
  );
  await expect(progressFrame.locator(".history .settled")).toHaveCount(3);
  await expect(progressFrame.locator(".deposit-balance")).toHaveCount(0);
  await test.step("The embedded widget renews without losing the chosen network", async () => {
    const first = await signedPost("deposit-sessions", { id: deposit.id });
    const second = await signedPost("deposit-sessions", { id: deposit.id });
    await page.goto(backend + "/health");
    await page.addScriptTag({ url: origin + "/rillpay.js" });
    await page.evaluate(
      ([first, second]) => {
        const host = document.createElement("div");
        document.body.append(host);
        const sdk = (
          window as unknown as {
            RillPay: {
              mountDeposit: (
                el: HTMLElement,
                options: object,
              ) => { destroy: () => void };
            };
          }
        ).RillPay;
        const sessions = [
          { ...first, expires_at: new Date(Date.now() + 62000).toISOString() },
          second,
        ];
        sdk.mountDeposit(host, {
          appearance: "inline",
          createSession: () => sessions.shift(),
          lang: "en-US",
        });
      },
      [first, second],
    );
    const frame = page.frameLocator("iframe");
    const refreshed = page.waitForRequest(
      (req) =>
        req.url().endsWith("/api/widget/v1/deposit") &&
        req.postDataJSON().session === new URL(second.url).hash.slice(1),
    );
    await frame.getByRole("button", { name: /Ethereum/ }).click();
    await expect(frame.locator(".address code")).toHaveText(a.address);
    await expect(
      frame.locator(".details").getByText("Contract Address"),
    ).toBeVisible();
    await refreshed;
    await expect(frame.locator(".address code")).toHaveText(a.address);
    await expect(frame.locator(".pay-card")).toHaveCSS(
      "border-top-width",
      "0px",
    );
    await expect(
      frame.locator(".widget-options h2, .deposit-balance"),
    ).toHaveCount(0);
    await expect(frame.getByRole("heading", { name: "Recents" })).toBeVisible();
    await expect(frame.locator(".history .payments li")).toHaveCount(4);
    await expect(frame.locator(".history .settled")).toHaveCount(3);
    await frame.getByRole("button", { name: "Change Address" }).click();
    await expect(
      frame.getByRole("menuitem", { name: /Add Address/ }),
    ).toBeDisabled();
    await frame.getByRole("menuitem", { name: /Address 2/ }).click();
    await expect(frame.locator(".address code")).toHaveText(b.address);
    await frame.getByRole("button", { name: "Submit Transaction ID" }).click();
    await frame.getByPlaceholder("0x…").fill(depositTx);
    await frame.getByRole("button", { name: "Submit", exact: true }).click();
    await expect(frame.locator("[data-sonner-toast]")).toHaveText("Confirmed");
    await page.setViewportSize({ width: 360, height: 800 });
    await expect
      .poll(() => frame.locator("body").evaluate((el) => el.scrollWidth))
      .toBeLessThanOrEqual(360);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("about:blank");
  });
  const shared =
    await test.step("Adding an application shares the treasury without an owner transaction", async () => {
      const nonce = async () => {
        const [owner] = await anvil(1, "eth_accounts", []);
        return anvil(1, "eth_getTransactionCount", [owner, "latest"]);
      };
      await page.goto("/");
      await button("Default Application").click();
      await page.getByRole("menuitem", { name: "Add Application" }).click();
      const dialog = page.getByRole("dialog");
      await dialog.getByLabel("Name").fill("Second application");
      const before = await nonce();
      const created = page.waitForResponse("**/api/admin/v1/applications");
      await dialog.getByRole("button", { name: "Create" }).click();
      const application = await (await created).json();
      expect(application.id).toMatch(/^app_[A-Za-z0-9]{24}$/);
      await button("Settings").click();
      await expect(
        page.getByText(application.id, { exact: true }),
      ).toBeVisible();
      await button("Second application").click();
      await page.getByRole("menuitem", { name: "Default Application" }).click();
      await expect(page.getByText("default", { exact: true })).toBeVisible();
      await page.goto("about:blank");
      expect(await nonce()).toEqual(before);
      const overview = await post("/api/admin/v1/overview", {
        application_id: application.id,
      });
      expect(overview.config.threshold).toBe("20");
      expect(
        overview.applications.find(
          (entry: { id: string }) => entry.id === application.id,
        ).ip_allowlist,
      ).toEqual([]);
      const application_id = application.id;
      const payment = await post("/api/admin/v1/create", {
        application_id,
        amount: "10",
        fiat: "USD",
      });
      expect(await readOrder(payment.id)).toEqual({ error: "NOT_FOUND" });
      const { quote } = await post("/api/checkout/v1/" + payment.token, {
        asset: "10-ETH",
      });
      await post("/api/admin/v1/simulate", {
        application_id,
        id: quote.id,
        amount: "0.01",
      });
      await expect
        .poll(
          async () =>
            (await post("/api/admin/v1/overview", { application_id })).balances,
        )
        .toMatchObject([{ id: quote.id }]);
      const { balances } = await post("/api/admin/v1/overview");
      expect(balances.some((row: { id: string }) => row.id === quote.id)).toBe(
        false,
      );
      const first = balances.find(
        (row: { asset: string }) => row.asset === "10-ETH",
      );
      expect(first.address).not.toEqual(quote.address);
      await test.step("A disabled application stops taking payments", async () => {
        const open = await post("/api/admin/v1/create", {
          application_id,
          amount: "10",
          fiat: "USD",
        });
        const checkout = "/api/checkout/v1/" + open.token;
        const failure = async (path: string, data: object) => {
          const response = await page.request.post(
            `http://localhost:${apiPort}${path}`,
            {
              headers: { origin, "X-Forwarded-For": "203.0.113.43" },
              data,
            },
          );
          expect(response.status()).toBe(403);
          return response.json();
        };
        await page.goto("/");
        await button("Default Application").click();
        await page
          .getByRole("menuitem", { name: "Second application" })
          .click();
        await button("Settings").click();
        const toggle = page.getByRole("switch", { name: "Enabled" });
        await expect(toggle).toBeChecked();
        const confirm = page.getByRole("dialog");
        await toggle.click();
        await expect(confirm).toContainText("Second application");
        await confirm.getByRole("button", { name: "Cancel" }).click();
        await expect(confirm).toHaveCount(0);
        await expect(toggle).toBeChecked();
        await toggle.click();
        await confirm
          .getByRole("button", { name: "Disable", exact: true })
          .click();
        await expect(toggle).not.toBeChecked();
        await button("Orders").click();
        await expect(
          page.getByText(/^This application is disabled\./),
        ).toBeVisible();
        await button("Settings").click();
        await expect(toggle).not.toBeChecked();
        await button("Second application").click();
        await expect(
          page.getByRole("menuitem", { name: /Second application.*Disabled/ }),
        ).toBeVisible();
        await page.keyboard.press("Escape");
        // A click while the menu fades out would be ignored.
        await expect(page.getByRole("menu")).toHaveCount(0);
        const error = { error: "APPLICATION_DISABLED" };
        expect(await failure(checkout, { asset: "10-ETH" })).toEqual(error);
        expect(
          await failure("/api/admin/v1/create", {
            application_id,
            amount: "10",
            fiat: "USD",
          }),
        ).toEqual(error);
        const tx = "0x" + "0".repeat(64);
        expect(await failure(checkout + "/history", {})).toEqual(error);
        expect(await failure(checkout + "/transactions", { tx })).toEqual(
          error,
        );
        for (const [action, id] of [
          ["sweep", quote.id],
          ["simulate", quote.id],
          ["cancel", open.id],
        ])
          expect(
            await failure("/api/admin/v1/" + action, {
              application_id,
              id,
              amount: "0.01",
            }),
          ).toEqual(error);
        // Other applications keep working.
        await post("/api/admin/v1/create", { amount: "10", fiat: "USD" });
        await toggle.click();
        await expect(toggle).toBeChecked();
        await post(checkout, {});
        await button("Second application").click();
        await page
          .getByRole("menuitem", { name: "Default Application" })
          .click();
        await page.goto("about:blank");
      });
      return {
        application_id,
        receivers: [first.address, quote.address] as string[],
      };
    });
  await post("/api/admin/v1/sweep-settings", {
    auto_sweep: true,
    threshold: "5",
    fee_bps: 5000,
  });
  await expect
    .poll(
      async () => {
        const { balances } = await post("/api/admin/v1/overview");
        return balances.map((item: { id: string }) => item.id);
      },
      { timeout: 40000, intervals: [3000] },
    )
    // The $3 Base deposit joins the other Base balances despite the $5 threshold.
    .toEqual([]);
  await test.step("A single sweep transaction collects both applications on Optimism", async () => {
    await expect
      .poll(
        async () =>
          (
            await post("/api/admin/v1/overview", {
              application_id: shared.application_id,
            })
          ).balances,
      )
      .toEqual([]);
    const receivers = shared.receivers.map(
      (address) => "0x" + address.slice(2).toLowerCase().padStart(64, "0"),
    );
    const logs: { transactionHash: string; topics: string[] }[] = await anvil(
      10,
      "eth_getLogs",
      [
        {
          fromBlock: "0x0",
          address: dashboard.network.deployer,
          topics: [null, receivers, "0x" + "0".repeat(64)],
        },
      ],
    );
    expect(logs.map((l) => l.topics[1]).sort()).toEqual(receivers.sort());
    expect(logs[0].transactionHash).toBe(logs[1].transactionHash);
  });
  expect((await details()).order.credited).toEqual("10");
  await test.step("Payment minimums accumulate by address and the qualified address accepts the tail", async () => {
    await post("/api/admin/v1/asset-minimum", { id: "1-USDC", amount: "2" });
    await post("/api/admin/v1/asset-minimum", { id: "1-USDT", amount: "2" });
    const options = [
      { chain_id: 1, token: "USDC" },
      { chain_id: 1, token: "USDT" },
    ];
    const low = await post("/api/admin/v1/create", {
      amount: "1",
      fiat: "USD",
      payment_options: options,
    });
    expect(
      await signedPost("addresses", { id: low.id, chain_id: 1, token: "USDC" }),
    ).toMatchObject({
      minimum: "2",
      amount_to_send: "2",
      remaining: "2",
      excess: "1",
    });
    const order = await post("/api/admin/v1/create", {
      amount: "3",
      fiat: "USD",
      payment_options: options,
    });
    const path = "/api/checkout/v1/" + order.token;
    const get = async (slot: number) => post(path, { slot, asset: "1-USDC" });
    const a = (await get(1)).quote;
    const b = (await get(2)).quote;
    for (const q of [a, b])
      await post("/api/admin/v1/simulate", { id: q.id, amount: "1" });
    await expect.poll(async () => (await get(1)).quote.accumulated).toBe("1");
    await expect.poll(async () => (await get(2)).quote.accumulated).toBe("1");
    expect((await get(1)).order.paid).toBe("0");
    const address = { id: order.id, chain_id: 1, token: "USDC", slot: 2 };
    expect(await signedPost("addresses", address)).toMatchObject({
      minimum: "2",
      accumulated: "1",
      remaining: "1",
      amount_to_send: "2",
    });
    const host = await paymentWidget(order.url);
    const frame = host.frameLocator("iframe");
    await frame
      .getByRole("button", { name: "USDC Ethereum", exact: true })
      .click();
    await expect(frame.locator(".address code")).toHaveText(a.address);
    await expect(
      frame.locator(".details .minimum-progress [role=status]"),
    ).toContainText("1 USDC");
    await expect(frame.locator(".minimum-progress small")).toHaveCount(0);
    await post("/api/admin/v1/simulate", { id: b.id, amount: "1" });
    await expect.poll(async () => (await post(path)).order.paid).toBe("2");
    await expect(frame.getByRole("alert")).toContainText("overpay by 1 USD");
    await frame.getByRole("button", { name: "Change Address" }).click();
    await frame.getByRole("menuitem", { name: /Address 2/ }).click();
    await expect(frame.locator(".address code")).toHaveText(b.address);
    await expect(frame.locator(".due")).toContainText("1 USDC");
    expect(await signedPost("addresses", address)).toMatchObject({
      minimum: "2",
      accumulated: "0",
      remaining: "0",
      amount_to_send: "1",
    });
    await expect(frame.getByText("Minimum Deposit")).toHaveCount(0);
    await frame
      .getByRole("button", { name: "USDT Ethereum", exact: true })
      .click();
    await expect(frame.locator(".due")).toContainText("2 USDT");
    expect(
      await signedPost("addresses", { ...address, token: "USDT" }),
    ).toMatchObject({
      accumulated: "0",
      remaining: "2",
      amount_to_send: "2",
      excess: "1",
    });
    await post("/api/admin/v1/simulate", { id: b.id, amount: "1" });
    await expect(frame.getByText("Payment Received")).toBeVisible();
    await host.close();
    const lowPath = "/api/checkout/v1/" + low.token;
    const lowQuote = async () => post(lowPath, { asset: "1-USDC" });
    await post("/api/admin/v1/simulate", {
      id: (await lowQuote()).quote.id,
      amount: "1",
    });
    await expect
      .poll(async () => (await lowQuote()).quote.accumulated)
      .toBe("1");
    await post("/api/admin/v1/asset-minimum", { id: "1-USDC", amount: "0.5" });
    expect((await lowQuote()).order).toMatchObject({
      status: "paid",
      paid: "1",
    });
    expect(await readOrder(low.id)).toMatchObject({
      status: "paid",
      paid: "1",
    });
    await post("/api/admin/v1/asset-minimum", { id: "1-USDT", amount: "0.5" });
  });
  await test.step("Converted deposits use the rate on arrival", async () => {
    await post("/api/admin/v1/mode", { mode: "auto" });
    const pair = { fiat: "USD", coin: "ETH" };
    await post("/api/admin/v1/rate", { ...pair, rate: "0.0008" });
    await post("/api/admin/v1/settings", {
      deposit_currency: "USD",
      deposit_precision: 2,
      deposit_convert: true,
    });
    await post("/api/admin/v1/asset-minimum", {
      id: "8453-ETH",
      amount: "0.001",
    });
    const account = await post("/api/admin/v1/create", {
      kind: "deposit",
      payment_options: [{ chain_id: 8453, token: "ETH" }],
    });
    const converted = (data?: object) => depositDetails(account.id, data);
    const asset = { asset: "8453-ETH" };
    const { quote } = await converted(asset);
    expect(quote).toMatchObject({ rate: "0.0008", source: "fixed" });
    const transfer = { id: quote.id, amount: "0.008" };
    const first = await post("/api/admin/v1/simulate", transfer);
    await expect.poll(async () => (await converted()).order.paid).toBe("10");

    // Send to the saved address without requesting another quote.
    await post("/api/admin/v1/remove-rate", pair);
    await post("/api/admin/v1/simulate", transfer);
    await expect.poll(async () => (await converted()).order.paid).toBe("26");
    expect((await converted(asset)).quote).toMatchObject({
      address: quote.address,
      rate: "0.0005",
      source: "auto",
      locked_until: null,
    });
    await signedPost("transactions", {
      id: account.id,
      chain_id: 8453,
      tx: first.tx,
    });
    expect((await converted()).recent_transactions).toMatchObject([
      { value: "16" },
      { value: "10" },
    ]);
    const session = await signedPost("deposit-sessions", { id: account.id });
    await page.goto(backend + "/health");
    await page.setContent(`<iframe src="${session.url}"></iframe>`);
    await expect(
      page.frameLocator("iframe").getByText("We convert each deposit to USD"),
    ).toBeVisible();
  });
  await test.step("New deposits use the application credit settings", async () => {
    await page.goto("/");
    await button("Settings").click();
    await page.getByLabel("Credit Currency").fill("usdc");
    await page.getByLabel("Credit Decimal Places").fill("3");
    await page.getByRole("switch", { name: "Convert Other Tokens" }).click();
    await button("Save").click();
    await expect(page.getByLabel("Credit Currency")).toHaveValue("USDC");
    const account = await signedPost("deposits", { order_id: "app-defaults" });
    const snapshot = await depositDetails(account.id);
    expect(snapshot.order).toMatchObject({
      fiat: "USDC",
      mixed: false,
      amount: "0",
    });
    expect(
      (await post("/api/admin/v1/overview", { kind: "deposit" })).orders.find(
        (row: { id: string }) => row.id === account.id,
      ),
    ).toMatchObject({ deposit_precision: 3 });
  });
  await test.step("An expired checkout reopens for a partial transfer and settles once paid", async () => {
    const end = Date.now() + 4000;
    const payment = await signedPost("payments", {
      order_id: "checkout-expiry",
      currency: "USD",
      amount: "100",
      expires_at: new Date(end).toISOString(),
      payment_options: [{ chain_id: 8453, token: "USDC" }],
    });
    expect(Date.parse(payment.expires_at)).toBe(end);
    expect(Date.parse((await readOrder(payment.id)).expires_at)).toBe(end);
    const path = "/api/checkout/v1/" + payment.token;
    const snapshot = () => post(path, { auto_select: true });
    const { quote } = await snapshot();
    const customer = await page.context().newPage();
    await customer.goto(payment.url);
    await expect(customer.getByText("Time Left to Pay")).toBeVisible();
    const expired = customer.getByText("Order Expired");
    await expect(expired).toBeVisible({ timeout: 8000 });
    await expect(customer.locator(".qr")).toHaveCount(0);
    expect((await snapshot()).order).toMatchObject({
      status: "open",
      expired: true,
    });
    const send = (amount: string) =>
      post("/api/admin/v1/simulate", { id: quote.id, amount });
    await send("40");
    await expect(customer.getByText("Remaining to Pay")).toBeVisible();
    await expect(customer.locator(".address code")).toHaveText(quote.address);
    await expect(expired).toBeVisible();
    await expect
      .poll(async () => Number((await readOrder(payment.id)).paid))
      .toBeGreaterThan(0);
    const partial = (await snapshot()).order;
    const expectedRemaining = (
      Math.ceil(Number(partial.remaining) * 100 - 1e-9) / 100
    )
      .toFixed(2)
      .replace(/\.00$/, "");
    await expect(customer.locator(".pay-head strong")).toHaveText(
      `${expectedRemaining} USD / 100 USD`,
    );
    await customer.reload();
    await expect(customer.locator(".qr")).toBeVisible();
    await expect(expired).toBeVisible();
    await send((await snapshot()).quote.amount_to_send);
    await expect(customer.getByText("Payment Received")).toBeVisible();
    await expect(expired).toHaveCount(0);
    expect((await readOrder(payment.id)).status).toBe("paid");
    await customer.close();
  });
  await test.step("Payments settle automatically after the quote grace period", async () => {
    const order = await post("/api/admin/v1/create", {
      amount: "10",
      fiat: "USD",
    });
    const path = "/api/checkout/v1/" + order.token;
    const { quote } = await post(path, { asset: "8453-USDC" });
    await anvil(8453, "evm_increaseTime", [86400]);
    const { tx } = await post("/api/admin/v1/simulate", {
      id: quote.id,
      amount: "10",
    });
    const history = async () => (await post(path + "/history")).transactions;
    await expect
      .poll(history)
      .toMatchObject([{ tx, status: "confirmed", reason: null }]);
    const [transfer] = await history();
    expect((await post(path)).order).toMatchObject({
      paid: transfer.value,
      status: "paid",
    });
    expect((await post(path)).order).not.toHaveProperty("closes");
  });
  await test.step("Access management, dynamic RBAC, subusers, invites, API keys and audit events", async () => {
    await page.goto("/");
    // Verify sidebar menu group ordering: Collection -> Treasury -> Access, with pinned Settings.
    const navGroups = page.locator("aside nav [role=group]");
    await expect(navGroups).toHaveCount(3);
    await expect(navGroups.nth(0)).toHaveAttribute("aria-label", "Collection");
    await expect(navGroups.nth(1)).toHaveAttribute("aria-label", "Treasury");
    await expect(navGroups.nth(2)).toHaveAttribute("aria-label", "Access");
    await expect(navGroups.nth(2).locator("button")).toHaveText([
      "Users",
      "Roles",
      "Audit Events",
    ]);

    // 1. Custom Role: create, edit, archive, restore.
    await button("Roles").click();
    await button("Create Role").click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Role Name").fill("Orders Auditor");
    const groupCheckbox = (group: string, action: string) =>
      dialog
        .locator(".perm-group")
        .filter({ hasText: group })
        .locator(".perm-action")
        .filter({ hasText: action })
        .locator("input[type=checkbox]");
    await groupCheckbox("Dashboard", "Read").check();
    await groupCheckbox("Orders", "Read").check();
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    const customRoleRow = page
      .locator("tbody tr")
      .filter({ hasText: "Orders Auditor" });
    await expect(customRoleRow).toContainText("2 permissions");
    await customRoleRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await groupCheckbox("Users", "Read").check();
    await groupCheckbox("Users", "Write").check();
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect(customRoleRow).toContainText("4 permissions");

    await customRoleRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Archive" }).click();
    await dialog.getByRole("button", { name: "Archive", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect(customRoleRow).toHaveCount(0);

    await button("Archived").click();
    await expect(customRoleRow).toBeVisible();
    await customRoleRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Restore" }).click();
    await dialog.getByRole("button", { name: "Restore", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await button("Active").click();
    await expect(customRoleRow).toBeVisible();

    // 2. Direct OPAQUE User Creation scoped to Second application with custom role.
    await button("Users").click();
    await button("Create User").click();
    const auditorPassword = randomBytes(16).toString("hex");
    await dialog.getByLabel("Username").fill("auditor");
    await dialog.getByLabel("Password", { exact: true }).fill(auditorPassword);
    await dialog.getByLabel("Confirm Password").fill(auditorPassword);
    // Create as subuser of test-admin (toggle Independent User off).
    await dialog.getByRole("switch", { name: "Independent User" }).click();
    await dialog.getByRole("button", { name: /^Role: / }).click();
    await page
      .getByRole("menuitem", { name: "Orders Auditor", exact: true })
      .click();
    await dialog.getByRole("switch", { name: "All Applications" }).click();
    await dialog
      .locator(".access-check-item")
      .filter({ hasText: "Second application" })
      .locator("input[type=checkbox]")
      .check();
    await dialog.getByRole("button", { name: "Create", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const auditorRow = page.locator("tbody tr").filter({
      has: page.locator(".font-medium", { hasText: /^auditor$/ }),
    });
    await expect(auditorRow).toContainText("Orders Auditor");
    await expect(auditorRow).toContainText("Second application");

    // 3. Log in as auditor in an isolated context and verify RBAC, app scope, and subuser creation.
    const auditorCtx = await browser.newContext({ baseURL: origin });
    const auditorPage = await auditorCtx.newPage();
    await auditorPage.goto("/");
    await auditorPage.getByLabel("Username").fill("auditor");
    await auditorPage.getByLabel("Password").fill(auditorPassword);
    await auditorPage
      .getByRole("button", { name: "Sign In", exact: true })
      .click();
    await expect(
      auditorPage.getByRole("button", { name: "Orders", exact: true }),
    ).toBeVisible({ timeout: 15000 });
    await expect(
      auditorPage.getByRole("button", { name: "Users", exact: true }),
    ).toBeVisible();
    await expect(
      auditorPage.getByRole("button", { name: "Roles", exact: true }),
    ).toHaveCount(0);
    await expect(
      auditorPage.getByRole("button", { name: "Audit Events", exact: true }),
    ).toHaveCount(0);
    await expect(
      auditorPage.getByRole("button", { name: "Settings", exact: true }),
    ).toHaveCount(0);
    await expect(
      auditorPage.getByRole("button", { name: "Networks", exact: true }),
    ).toHaveCount(0);

    // Auditor cannot access default application via API.
    const deniedDefault = await auditorPage.request.post(
      `http://localhost:${apiPort}/api/admin/v1/overview`,
      {
        headers: { origin, "X-Forwarded-For": "203.0.113.51" },
        data: { application_id: "default" },
      },
    );
    expect(deniedDefault.status()).toBe(403);

    // Auditor creates a subuser under themselves and sees only their own subtree.
    await auditorPage
      .getByRole("button", { name: "Users", exact: true })
      .click();
    await expect(auditorPage.locator("tbody tr")).toHaveCount(1);
    await auditorPage.getByRole("button", { name: "Create User" }).click();
    const subDialog = auditorPage.getByRole("dialog");
    const subPassword = randomBytes(16).toString("hex");
    await subDialog.getByLabel("Username").fill("auditor-sub");
    await subDialog.getByLabel("Password", { exact: true }).fill(subPassword);
    await subDialog.getByLabel("Confirm Password").fill(subPassword);
    await subDialog
      .getByRole("button", { name: "Create", exact: true })
      .click();
    await expect(subDialog).toHaveCount(0);
    await expect(auditorPage.locator("tbody tr")).toHaveCount(2);
    await expect(
      auditorPage.locator("tbody tr td:first-child .font-medium"),
    ).toHaveText(["auditor", "auditor-sub"]);

    // 4. Upgraded Invite Link (single-use consumption).
    await button("Invite").click();
    await dialog.getByLabel("Username").fill("invited-op");
    await dialog.getByRole("button", { name: /^Role: / }).click();
    await page.getByRole("menuitem", { name: "Operator", exact: true }).click();
    await dialog.getByRole("switch", { name: "All Applications" }).click();
    await dialog
      .locator(".access-check-item")
      .filter({ hasText: "Default Application" })
      .locator("input[type=checkbox]")
      .check();
    await dialog
      .getByRole("button", { name: "Create Invite", exact: true })
      .click();
    const inviteUrl = await dialog.locator(".address code").innerText();
    expect(inviteUrl).toContain("/?invite=");
    await dialog.getByRole("button", { name: "Done", exact: true }).click();

    const inviteCtx = await browser.newContext({ baseURL: origin });
    const invitePage = await inviteCtx.newPage();
    await invitePage.goto(inviteUrl);
    const invitePassword = randomBytes(16).toString("hex");
    await invitePage.getByLabel("Username").fill("invited-op");
    await invitePage.getByLabel("Password").fill(invitePassword);
    await invitePage
      .getByRole("button", { name: "Create Account", exact: true })
      .click();
    await expect(
      invitePage.getByRole("button", { name: "Orders", exact: true }),
    ).toBeVisible({ timeout: 15000 });
    // Reusing the invite link must fail now that it was consumed.
    const reuse = await invitePage.request.post(
      `http://localhost:${apiPort}/api/admin/v1/auth-register`,
      {
        headers: { origin, "X-Forwarded-For": "203.0.113.52" },
        data: {
          name: "invited-op",
          invite: new URL(inviteUrl).searchParams.get("invite"),
          message: "",
        },
      },
    );
    expect(reuse.status()).toBe(403);
    await inviteCtx.close();

    // 5. Per-user Scoped Admin API Key (Bearer auth, scope enforcement, revocation).
    await auditorRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await dialog.getByRole("switch", { name: "API Key Access" }).click();
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    await auditorRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "API Keys" }).click();
    await page.getByRole("button", { name: "Create API Key" }).click();
    const keyDialog = page.getByRole("dialog", { name: "Create API Key" });
    await keyDialog.getByLabel("Key Name").fill("Orders Reader");
    await keyDialog.getByRole("button", { name: "Clear", exact: true }).click();
    await keyDialog
      .locator(".perm-group")
      .filter({ hasText: "Orders" })
      .locator(".perm-action")
      .filter({ hasText: "Read" })
      .locator("input[type=checkbox]")
      .check();
    await keyDialog
      .getByRole("button", { name: "Create", exact: true })
      .click();
    const issuedDialog = page.getByRole("dialog", { name: "API Key Created" });
    const rawKey = await issuedDialog.locator(".address code").innerText();
    expect(rawKey).toMatch(/^rpk_/);
    await issuedDialog
      .getByRole("button", { name: "Done", exact: true })
      .click();

    // Bearer call works WITHOUT an Origin header for permitted action & app.
    const bearerHeaders = {
      Authorization: `Bearer ${rawKey}`,
      "X-Forwarded-For": "203.0.113.53",
    };
    const keyOk = await request.post(backend + "/api/admin/v1/overview", {
      headers: bearerHeaders,
      data: {
        application_id: shared.application_id,
        sections: ["orders"],
      },
    });
    expect(keyOk.status()).toBe(200);
    // Denied outside key scopes (users:read was not included in the key).
    const keyOutOfScope = await request.post(
      backend + "/api/admin/v1/users-list",
      { headers: bearerHeaders, data: {} },
    );
    expect(keyOutOfScope.status()).toBe(403);
    // Denied outside user's app scope (default application).
    const keyWrongApp = await request.post(backend + "/api/admin/v1/overview", {
      headers: bearerHeaders,
      data: { application_id: "default", sections: ["orders"] },
    });
    expect(keyWrongApp.status()).toBe(403);

    // Revoke the key and confirm immediate rejection.
    await page.getByRole("button", { name: "Revoke", exact: true }).click();
    await page
      .getByRole("dialog", { name: "Revoke API Key" })
      .getByRole("button", { name: "Revoke", exact: true })
      .click();
    await expect(
      page.getByRole("dialog", { name: "Revoke API Key" }),
    ).toHaveCount(0);
    const keyRevoked = await request.post(backend + "/api/admin/v1/overview", {
      headers: bearerHeaders,
      data: { application_id: shared.application_id, sections: ["orders"] },
    });
    expect(keyRevoked.status()).toBe(401);
    await page.keyboard.press("Escape");

    // 6. Disabling auditor immediately invalidates their active session.
    await auditorRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await dialog.getByRole("switch", { name: "Enabled" }).click();
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const killedSession = await auditorPage.request.post(
      `http://localhost:${apiPort}/api/admin/v1/auth-status`,
      { headers: { origin, "X-Forwarded-For": "203.0.113.54" }, data: {} },
    );
    expect((await killedSession.json()).user).toBeNull();

    // Re-enable auditor and reset their password via OPAQUE.
    await auditorRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await dialog.getByRole("switch", { name: "Enabled" }).click();
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toHaveCount(0);

    const newAuditorPassword = randomBytes(16).toString("hex");
    await auditorRow.getByRole("button", { name: "More" }).click();
    await page.getByRole("menuitem", { name: "Reset Password" }).click();
    await dialog.getByLabel("New Password").fill(newAuditorPassword);
    await dialog.getByLabel("Confirm Password").fill(newAuditorPassword);
    await dialog
      .getByRole("button", { name: "Reset Password", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);

    await auditorPage.goto("/");
    await auditorPage.getByLabel("Username").fill("auditor");
    await auditorPage.getByLabel("Password").fill(newAuditorPassword);
    await auditorPage
      .getByRole("button", { name: "Sign In", exact: true })
      .click();
    await expect(
      auditorPage.getByRole("button", { name: "Orders", exact: true }),
    ).toBeVisible({ timeout: 15000 });
    await auditorCtx.close();

    // 7. Audit Events page displays and filters all recorded events.
    await button("Audit Events").click();
    await expect(page.locator("tbody tr").first()).toBeVisible();
    await page.getByPlaceholder("Filter by Action").fill("user.api-key.create");
    await expect(page.locator("tbody tr")).toHaveCount(1);
    await expect(page.locator("tbody")).toContainText("auditor");
    await page
      .locator("tbody tr")
      .first()
      .getByRole("button", { name: "Details" })
      .click();
    await expect(
      page.getByRole("dialog", { name: "Audit Event Details" }),
    ).toContainText("Orders Reader");
    await page.keyboard.press("Escape");
  });
});
