Create payments and deposit accounts, read their state, and receive webhooks when money arrives.

A gateway runs either on real networks or on local test networks. Ask its operator which one you are connected to before you send funds.

For native currency payments, use automatic gas estimation. A receiver can have deployed code after its first sweep, so a fixed 21,000 gas limit may fail.

## Gateway URL

Replace `{gateway_origin}` in the examples with the public origin of your RillPay instance, including the scheme, hostname and any non-default port. Omit the trailing slash. Use this same origin for API requests, the signed `@target-uri` and both widget scripts. All paths beginning with `/api/` are relative to that origin.

## Quick Start

1. Select your application in the dashboard and create an API key under **Settings**. The API secret and webhook secret are shown once. You can replace each one later without changing the other.
2. Send a signed `POST /api/v1/payments` and redirect the customer to the returned `url`.
3. Handle the `payment.paid` webhook, or read `GET /api/v1/orders/{id}`, before you deliver the goods.

A **payment** expects one amount. A **deposit account** stays open and credits transfers separately for each receiving address, chain and token contract.

Store IDs exactly as returned, including capitalization and punctuation. The default application uses `default`. New application IDs start with `app_` followed by 24 case-sensitive alphanumeric characters. Requests, idempotency keys, orders and webhook deliveries are scoped to the signing application. Payment and deposit IDs start with `pay_` and `dep_` respectively, followed by 24 case-sensitive alphanumeric characters.

## Sign a Request

Requests are signed with [RFC 9421](https://www.rfc-editor.org/rfc/rfc9421.html) and HMAC-SHA256. `networks` and `assets` need no signature.

Cover exactly these components, in this order:

| Request | Components |
| --- | --- |
| `GET` | `@method`, `@target-uri` |
| `POST` | `@method`, `@target-uri`, `content-type`, `content-digest`, `idempotency-key` |

Add these signature parameters:

| Parameter | Value |
| --- | --- |
| `created` | Unix time in seconds, within 300 seconds of the server clock |
| `nonce` | 16 random bytes as 32 lowercase hex characters, new for every request |
| `alg` | `hmac-sha256` |
| `keyid` | The application ID shown with the API secret |

The API secret is Base64. Decode it to get the HMAC key. A signed `POST` looks like this:

```http
POST /api/v1/payments HTTP/1.1
Content-Type: application/json
Content-Digest: sha-256=:<Base64 SHA-256 of the body>:
Idempotency-Key: order-20261224-001
Signature-Input: sig1=("@method" "@target-uri" "content-type" "content-digest" "idempotency-key");created=1798070400;nonce="000102030405060708090a0b0c0d0e0f";alg="hmac-sha256";keyid="<Application ID>"
Signature: sig1=:<Base64 HMAC-SHA256 of the signature base>:
```

The signature base has one line per component, then the parameters. Lines are joined with `\n`, with no newline at the end:

```text
"@method": POST
"@target-uri": {gateway_origin}/api/v1/payments
"content-type": application/json
"content-digest": sha-256=:<Base64 SHA-256 of the body>:
"idempotency-key": order-20261224-001
"@signature-params": ("@method" "@target-uri" "content-type" "content-digest" "idempotency-key");created=1798070400;nonce="000102030405060708090a0b0c0d0e0f";alg="hmac-sha256";keyid="<Application ID>"
```

Sign the full public URL, including any query string, and the exact body bytes you send. `Content-Type` must be exactly `application/json`. Bodies are limited to 64 KiB.

`resources/signing-vectors.json` in the repository has complete requests and webhooks with their expected signatures.

## Retry Safely

Every `POST` needs an `Idempotency-Key` of 1 to 128 bytes.

- To retry, send the same key and the same body with a new nonce and signature. A request that already succeeded returns its first response again.
- The same key with a different body or endpoint returns `CONFLICT`.
- Failed requests are not stored, so you can fix the problem and use the same key.
- `POST /api/v1/addresses` is not stored either. Repeating it returns the same address with current amounts.

Retry `429`, `500` and `503` with increasing delays. Follow `Retry-After` on `429`. Do not retry other `4xx` responses unchanged, except `TX_NOT_FOUND`, which can clear once the transaction reaches the network.

## Payment Links

Payments open at `/pay/{token}`. Send the customer the returned `url` or add `?embed=1` for an iframe. Anyone with a payment link can see that payment.

To set a checkout deadline, include `"expires_at":"2030-01-01T12:15:00Z"` in `POST /api/v1/payments`. Use a future RFC 3339 timestamp with a time zone. Invalid or past values return `400 INVALID_EXPIRES_AT`. The creation response and signed order query return `expires_at` in UTC, or `null` for payments without a deadline.

At the deadline, hosted checkout and the iframe show an expiry notice and keep tracking transfers. They hide payment instructions until a transfer is detected. Customers who started paying can still pay the balance, including when the first transfer is pending or below the token minimum. Once pending funds cover the balance, checkout shows confirmation progress. The order stays `open` until paid or explicitly closed. Late transfers count toward the same amount and trigger `payment.paid` when the payment qualifies. Custom checkouts can use `expires_at` to display the same notice. The rate lock has its own deadline.

For hosted checkout, you can include an optional `redirect_url` in the signed `POST /api/v1/payments` body. Supply an absolute HTTPS URL of at most 2048 bytes without embedded credentials. Build it on your server using your application origin and an order reference, for example `{store_origin}/orders/cart-105`. Invalid destinations return `400 INVALID_REDIRECT_URL`.

Once the payment is `paid`, the success page shows a return button with the application name and redirects after three seconds. The gateway preserves the query and fragment and adds no payment parameters. Without a destination the success page stays open. Embedded checkout leaves navigation to the host via `onStatus`. Verify payment on the server before fulfillment.

## Headless Payments

Keep your signing key on the server. Map each business order to a payment ID. Your frontend can use your own authenticated endpoints throughout checkout.

1. Sign `POST /api/v1/payments` with a stable idempotency key and a body such as `{"order_id":"cart-105","currency":"USD","amount":"24.99","payment_options":[{"chain_id":8453,"token":"USDC"}]}`. Save the returned `id`.
2. Read `GET /api/v1/orders/{id}`. Offer its `assets` while the order is `open`. These reflect the enabled networks, your `payment_options` and any single-token restriction after partial payment. Look up network names and confirmation policies with `GET /api/v1/networks`.
3. Sign `POST /api/v1/addresses` with the payment ID, selected asset and slot. For example, `{"id":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za","chain_id":8453,"token":"USDC","slot":1}`. Include `contract` for ambiguous symbols. Show the address, network, token, QR code and `amount_to_send`. Display positive `excess` in the order currency before the customer sends funds. Keep monetary values as decimal strings.
4. Poll the order while the customer waits. Refresh the address quote when pending or confirmed payments change. `amount_due` reflects confirmed funds. `amount_to_send` also subtracts transfers still confirming at that address on the same chain and contract. At zero, hide the QR code and wait for confirmation. When `other_pending` is true, another transfer may lower the balance. Wait for it to settle before asking for more money.
5. On `payment.partial`, refresh the order and quote. Confirm fulfillment once per order from the verified `payment.paid` webhook or signed `status: "paid"`. See the [address and history details](#addresses-and-transactions) for rate expiry and manual checks.

To close an open payment, sign `POST /api/v1/payment-cancellations` with `{"id":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za"}`. The response contains the ID and `status: "closed"`. Retry with the original idempotency key. Paid and closed payments return `400 CLOSED` for a new attempt. Cancellation is final. Transfers that have yet to settle, including those already mined, go to review.

## Embedded Payment Widget

Pass the payment URL from your backend to the browser. Load the script from the same gateway as the payment URL.

```html
<div id="payment"></div>
<script src="{gateway_origin}/rillpay.js"></script>
<script>
  function showPayment(payment) {
    return RillPay.mountPayment(document.querySelector("#payment"), {
      url: payment.url,
      lang: "zh-CN",
      onStatus({ id, status, paid, amount, currency, confirming }) {
        console.log(id, status, paid, amount, currency, confirming)
      },
      onError(error) {
        console.error(error.message)
      },
    })
  }
</script>
```

The iframe adjusts its height and offers the same asset selection, address changes, rate refresh and transaction submission as hosted checkout. Use `onStatus` for UI updates and verify settlement on your server. Call the handle's `destroy()` before replacing the order or unmounting. Closing the widget leaves the payment open.

## Embedded Deposit Widget

Use the same account as in [Headless Deposits](#headless-deposits). Implement `POST /wallet/deposit-session` on your server. Authenticate the user on every call, look up their stored account ID and sign `POST /api/v1/deposit-sessions` with `{"id":"dep_4HtNK2wP9xCv7rFm5SqB3yAd"}`. Generate a fresh idempotency key for each renewal. Retry the same attempt with its original key. Return the gateway JSON (`url` and `expires_at`) with `Cache-Control: no-store`. Keep signing secrets on your server.

```html
<div id="deposit"></div>
<script src="{gateway_origin}/rillpay.js"></script>
<script>
  const widget = RillPay.mountDeposit(document.querySelector("#deposit"), {
    lang: "zh-CN",
    appearance: "inline",
    async createSession() {
      const response = await fetch("/wallet/deposit-session", {
        method: "POST",
        signal: AbortSignal.timeout(10000),
      })
      if (!response.ok) {
        throw Object.assign(new Error("Deposit session unavailable"), {
          status: response.status,
        })
      }
      return response.json()
    },
    onError(error) {
      console.error(error.message)
    },
  })
</script>
```

Use `appearance: "inline"` inside an existing wallet panel. The host supplies the title, outer padding, border and balance. The widget shows the accumulating amount, deposit instructions and Recents. Omit `appearance` for the default card with a title and border.

The script sizes the iframe, refreshes one minute before the 15-minute session expires, and checks again when the tab becomes visible. It preserves the selected asset, network and address slot. A 401 or 403 from your callback removes the frame. Transient failures retry after 15 seconds. Call `widget.destroy()` on logout, account change or unmount. The old session expires independently. Call `widget.refresh()` to request an immediate renewal.

For a single session, set an iframe's `src` to the full returned URL including its fragment, with `allow="clipboard-write"`. Direct iframe embeds expire after 15 minutes. Customers can switch addresses, add a slot, submit a transaction ID and view the selected asset’s minimum and accumulating amount. Recents shows up to 10 transfers in total, with pending transfers first. Each row includes the amount, network and transaction ID. It refreshes every two seconds while confirming. Block-depth networks show a progress bar. Safe and finalized networks show the block tag they are waiting for. Settled transactions appear individually, newest first, with credited, accumulating or review status. Verify the `deposit.credited` webhook and apply each `credit_id` once, even when multiple transfers share it.

## Headless Deposits

In **Settings → Deposits**, set the credit currency, decimal places (0–48) and whether to convert other tokens. New accounts default to USD, two decimal places and automatic conversion. With conversion off, choose an enabled token as the credit currency. After the first confirmed deposit, the account accepts that asset and its equivalent presets on other networks. Custom contracts with the same symbol remain distinct. Existing accounts keep their original settings.

Sign `POST /api/v1/deposits` with a stable idempotency key per customer and a body such as `{"order_id":"user-105"}`. Store the returned `id` with the authenticated customer and reuse it. The only optional field is `payment_options`, an array of allowed assets in the same format as payments. Remove `currency`, `amount` and `mixed` from new requests. Unknown fields return `400 INVALID_INPUT`.

On `GET /api/v1/orders/{id}`, branch on `kind`. A `payment` exposes `amount`, `paid`, `tolerance`, `mixed`, `expires_at` and `url`. A `deposit` exposes these fields in addition to the shared order ID, status, currency, assets, addresses and pending transactions.

| Deposit field | Meaning |
| --- | --- |
| `received` | Confirmed total including funds still accumulating |
| `credited` | Total credited in the account currency |
| `credit_precision` | Decimal places per credit |
| `convert_other_tokens` | Whether the account converts other tokens |

Each receiving address, chain and token contract accumulates separately. Switching address slots changes the progress shown. With a 10 USDC minimum on each network, 8 USDC on Ethereum and 3 USDC on Base both wait. Another 2 USDC at the same Ethereum address credits the 10 USDC there. The 3 USDC on Base keeps accumulating.

Set the minimum for each token in **Assets**. Each transfer keeps its conversion rate at confirmation. Once a group reaches its token minimum, its value joins the account's carried remainder. RillPay rounds the credit down to the account precision and carries the rest forward. If the total is below one credit unit, the account waits for another qualifying deposit. Only positive credits generate `deposit.credited`.

## Customer IP for Headless Checkout

On `POST /api/v1/addresses` for a payment or deposit, your server can include one IPv4 or IPv6 address in `client_ip`. Read it from the connection or your trusted reverse proxy and include it before computing the body digest and signature.

```json
{"id":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za","chain_id":8453,"token":"USDC","slot":2,"client_ip":"203.0.113.7"}
```

Each application has a separate limit of 30 additional addresses per hour for each reported IPv4 or IPv6 /64. The primary slot and reusing an existing slot are free. Omit the field for server jobs without customer context. A port, CIDR or proxy list returns `400 INVALID_CLIENT_IP`. The gateway uses the source address of your application server for its allowlist and the 300 requests per minute ingress limit. The gateway's own reverse proxy sets `X-Forwarded-For`. Hosted checkout and embedded payments obtain the browser IP directly through that proxy.

## Addresses and Transactions

1. Read `assets` on `GET /api/v1/orders/{id}` for the order's eligible choices. Get network names and confirmation policies from `GET /api/v1/networks`.
2. When the customer picks an asset, send its `chain_id`, `token` and `contract` to `POST /api/v1/addresses` with the order `id`.
3. Show the returned `address` with a QR code, the network and the token. Warn that other tokens or networks may be delayed or lost.
4. Read `GET /api/v1/orders/{id}` for totals and `pending_transactions`, which are transfers waiting for confirmations.
5. Read `GET /api/v1/orders/{id}/transactions` for the history. To get older entries, send `next` as `cursor`.

Webhooks tell you when to read again. Pending transfers send no webhook, so poll the order every few seconds while the customer waits.

| Show | Payment | Deposit account |
| --- | --- | --- |
| Amount | `amount_to_send`, adjusted for matching pending transfers | None. The customer chooses the amount |
| Minimum | `minimum`, `accumulated` and `remaining` in tokens, `excess` in order currency | `minimum`, `accumulated` and `remaining` in the selected token at this address on this chain |
| Time limit | `rate_locked_until`, if it is not null | None |
| Progress | `paid` of `amount` | `credited` across the account. Use the address response for per-asset progress |

For payments, stop showing the expired amount at `rate_locked_until`. Request the same `slot` again for a new amount at the same address. The block timestamp determines which rate applies. The old rate has up to one hour of grace, ending when a new rate takes effect or the order closes. After the grace period, RillPay automatically values the transfer at the current rate when it confirms. If no current rate is available, the transfer goes to review as `unpriced`.

Lowering a token minimum immediately rechecks accumulating funds on open orders. A newly qualified balance can trigger a webhook that references an earlier transaction. Deduplicate payments by order ID and deposit credits by `credit_id`.

For payments, `paid` includes confirmed funds once their receiving address, chain and token contract meet the token minimum. A `payment.partial` event can leave `paid` unchanged. Each group keeps its own `accumulated` amount. The token gap to its minimum is `remaining`. The quote includes that gap in `amount_due` when necessary. All enabled choices allowed by the order remain available even for a small balance.

For example, on a 3 USD payment with a 2 USDC minimum at parity, 1 USDC each at three addresses leaves `paid` at zero. Another 1 USDC at the first address counts both tokens. That address can take the final 1 USDC while its qualifying balance remains unswept. Sending 1 USDC at the second address releases 2 USDC instead, with `excess` of 1 USD. Switching to a fresh 2 USDT minimum at parity requires 2 USDT and shows the same excess.

Customers can reuse a deposit address. For deposits that require conversion, the displayed `rate` and `minimum` can change. RillPay applies the market rate or your configured fixed rate when it processes each confirmed transfer. The webhook reports the applied `rate`. If a current rate is unavailable, the transfer goes to review with reason `unpriced`.

To give a customer another address, request the next `slot` in sequence. Slot 2 is available immediately. Wait 10 minutes between additional addresses. A payment has at most 3 addresses in total. A deposit account has at most 10, with up to 3 additional addresses in any rolling 24 hours. You can reuse any issued slot. Each slot has the same address on every network.

The signed order response lists issued `addresses` by slot, the `address_limit` and any temporary cooldown in `next_address_at`. An order at its lifetime cap returns `400 ADDRESS_LIMIT` for a new slot. A temporary address limit returns `429 TOO_MANY_ADDRESSES` with `Retry-After` in seconds. Reusing a slot for a new asset or rate consumes no address quota.

Each history entry is in one of these states:

| State | Fields |
| --- | --- |
| Credited | `status` is `confirmed` and `credit_id` is set |
| Accumulating | `status` is `confirmed` and `credit_id` is null, for deposit accounts |
| In review | `status` is `review`, with the cause in `reason`. It is not counted |

If a transfer does not appear, send its hash to `POST /api/v1/transactions`.

## Amounts

Amounts are decimal strings, never JSON numbers. RillPay groups qualifying transfers by their recorded exchange rate before conversion. Use the order totals and webhook credits for accounting, since summing individual 48-decimal transfer values can lose fractions. They can have trailing zeros, so compare them as decimals. `currency` is the unit of the order, such as `USD` or `ETH`. `token` is the asset the customer sent.

## Errors

Every error is JSON with one stable code: `{"error":"INVALID_AMOUNT"}`. Each endpoint lists the codes it can return. A body over 64 KiB returns `413` without a code.

`UNAUTHORIZED` covers every signature problem: the clock, a reused nonce, the component order, the digest or the secret.

## Limits

- 120 new addresses per minute per application across all orders, including hosted pages.
- 40 attempts to issue addresses or quotes per minute per order.
- Hosted checkout allows 30 additional addresses per hour per IPv4 address or IPv6 /64 network. The first address of each order is exempt from this hourly limit.
- 300 requests per minute for each IPv4 address or IPv6 /64 network. This limit is shared with the dashboard and checkout.
- If you set an IP allowlist in Settings, signed requests from other addresses return `IP_NOT_ALLOWED`.
- If an owner turns the application off in Settings, every signed request, hosted page and widget returns `APPLICATION_DISABLED`, including for finished orders. Transfers already sent are still credited, and webhooks are still delivered.

## Receive Webhooks

Set an HTTPS address in Settings. Webhooks follow [Standard Webhooks](https://www.standardwebhooks.com), so its libraries can verify them.

| Header | Value |
| --- | --- |
| `webhook-id` | ID of the event, the same on every attempt |
| `webhook-timestamp` | Unix time of this attempt |
| `webhook-signature` | `v1,` followed by the Base64 HMAC-SHA256 of `{webhook-id}.{webhook-timestamp}.{body}` |
| `webhook-version` | `1` |

The webhook secret starts with `whsec_`. Base64-decode the rest to get the HMAC key. Verify the raw body before you parse it, and reject old timestamps.

- Reply with any `2xx` status within 8 seconds. Redirects are not followed.
- A failed delivery is retried after 30 seconds, and the delay doubles each time. It stops after 12 attempts, about 17 hours. You can send it again from Settings.
- Events can arrive twice or out of order. Store `webhook-id` to skip duplicates, and read the order when you need its current state.
- For `deposit.credited`, check that `currency` matches the customer balance currency and add `credit` once per `credit_id`. The original transfer is recorded in `amount` and `token`.

For example, a customer sends 1.000001 USDC to a USD account. At an illustrative rate of 1.25 USDC per USD, the transfer is worth 0.8000008 USD. With two decimal places and no previous remainder, the account credits 0.80 USD and carries 0.0000008 USD forward once the token minimum is met. The webhook includes these fields.

```json
{
  "type": "deposit.credited",
  "token": "USDC",
  "amount": "1.000001",
  "currency": "USD",
  "rate": "1.25",
  "value": "0.8000008",
  "credit": "0.80",
  "credit_id": "crd_6YbmQ8sE3fJz9LvR2tXn7WaC"
}
```
