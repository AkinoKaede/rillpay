//! The `OpenAPI` document and reference page for the Application API.
//!
//! `Order` and `events::Receipt` are the types the gateway serializes, so their
//! documentation cannot drift from the API. The guide is `resources/application-api.md`.

use crate::events::Receipt;
use axum::{Json, response::Html};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::{OpenApi, ToSchema};
use utoipa_scalar::Scalar;

/// One asset the customer may pay with.
#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PaymentOption {
    /// Network ID from `GET /api/v1/networks`.
    #[schema(example = 8453)]
    chain_id: i32,
    /// Token symbol from `GET /api/v1/assets`.
    #[schema(example = "USDC", max_length = 12)]
    token: String,
    /// Contract address. Needed only when a network has two tokens with this symbol.
    #[schema(example = json!(null), pattern = "^0x[0-9a-fA-F]{40}$")]
    contract: Option<String>,
}

#[derive(ToSchema, Serialize)]
struct CreatePayment {
    /// Your ID for this payment. Unique among your payments.
    #[schema(example = "20261224-001", min_length = 1, max_length = 128)]
    order_id: String,
    /// Unit of `amount`: a fiat currency or a token symbol.
    #[schema(
        example = "USD",
        pattern = "^([0-9A-Za-z]{1,12}|[Uu][Ss][Dd][Cc][.][Ee])$"
    )]
    currency: String,
    /// Amount to collect. Greater than zero.
    #[schema(example = "100.00", pattern = r"^[0-9]+(\.[0-9]+)?$", max_length = 60)]
    amount: String,
    /// Optional future RFC 3339 checkout deadline. Omit for no deadline.
    /// After expiry customers with partial payments can still pay the balance.
    /// Transfers can still settle and trigger `payment.paid`.
    #[schema(value_type = Option<String>, format = DateTime, example = "2030-01-01T12:15:00Z")]
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Optional HTTPS destination for hosted checkout after payment. Customers can
    /// return immediately or wait three seconds. Embedded payments use onStatus.
    #[schema(format = "uri", max_length = 2048)]
    redirect_url: Option<String>,
    /// Shortfall you accept, in `currency`. Must be lower than `amount`.
    #[schema(
        example = "0.50",
        default = "0",
        pattern = r"^[0-9]+(\.[0-9]+)?$",
        max_length = 60
    )]
    tolerance: Option<String>,
    /// Whether the customer may combine different tokens. If false, one token must cover the payment.
    #[schema(default = true)]
    mixed: Option<bool>,
    /// Assets to offer. Leave out to offer every enabled asset.
    #[schema(min_items = 1, max_items = 128)]
    payment_options: Option<Vec<PaymentOption>>,
}

#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateDeposit {
    /// Your ID for this account, such as a customer ID. Unique among your deposit accounts.
    #[schema(example = "user-105", min_length = 1, max_length = 128)]
    pub order_id: String,
    /// Assets to offer. Leave out to offer every enabled asset.
    #[schema(min_items = 1, max_items = 128)]
    pub payment_options: Option<Vec<PaymentOption>>,
}

#[derive(ToSchema, Serialize)]
struct DepositAccount {
    /// Stable account identifier. Use this for addresses, sessions and history.
    #[schema(example = "dep_4HtNK2wP9xCv7rFm5SqB3yAd")]
    id: String,
}

#[derive(ToSchema, Serialize)]
struct DepositSession {
    /// Short-lived iframe source. Keep the fragment intact.
    url: String,
    #[schema(value_type = String, format = DateTime)]
    expires_at: chrono::DateTime<chrono::Utc>,
}

#[derive(ToSchema, Serialize)]
struct PaymentLink {
    /// Checkout deadline, or null when the payment has no deadline.
    #[schema(value_type = Option<String>, format = DateTime)]
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
    /// `RillPay` ID. Use it to read the order.
    #[schema(example = "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za")]
    id: String,
    /// Access token of the checkout page.
    #[schema(example = "p3T0Zk1hT7m9yQvXo2c8Rr5uJ4nLwE6sAaBbCcDdEeF")]
    token: String,
    /// Absolute checkout URL at `/pay/{token}`. Add `?embed=1` to show it in an iframe.
    /// Anyone with this link can open the page, so share it only with the customer.
    #[schema(format = "uri")]
    url: String,
}

#[derive(ToSchema, Serialize)]
struct VerifyTransaction {
    /// `RillPay` ID of the payment or deposit account.
    #[schema(example = "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za")]
    id: String,
    /// Network the transaction was sent on.
    #[schema(example = 8453)]
    chain_id: i32,
    /// Transaction hash.
    #[schema(
        example = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060",
        pattern = "^0x[0-9a-fA-F]{64}$"
    )]
    tx: String,
}

/// `pending`: waiting for confirmations. `confirmed`: counted toward the order.
/// `review`: received, but not counted. Check it in the dashboard.
#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum TransactionStatus {
    Pending,
    Confirmed,
    Review,
}

#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettledStatus {
    Confirmed,
    Review,
}

#[derive(ToSchema, Serialize)]
struct AssignAddress {
    /// `RillPay` ID of the payment or deposit account.
    #[schema(example = "dep_4HtNK2wP9xCv7rFm5SqB3yAd")]
    id: String,
    /// Network the customer chose.
    #[schema(example = 8453)]
    chain_id: i32,
    /// Token the customer chose. The order must accept it.
    #[schema(example = "USDC", max_length = 12)]
    token: String,
    /// Contract address. Needed only when a network has two tokens with this symbol.
    #[schema(example = json!(null), pattern = "^0x[0-9a-fA-F]{40}$")]
    contract: Option<String>,
    /// Customer IP observed by your server. Optional single IPv4 or IPv6 address.
    /// Used only for the application's per-customer additional-address limit.
    #[schema(example = "203.0.113.7")]
    client_ip: Option<String>,
    /// Request slots in sequence. Payments allow 3 addresses and deposits 10.
    /// Repeat the same slot to refresh a rate.
    #[schema(example = 1, default = 1, minimum = 1, maximum = 10)]
    slot: Option<u32>,
}

/// `confirmations`: a number of blocks. `safe` and `finalized`: the block tag of the network.
#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ConfirmationMode {
    Confirmations,
    Safe,
    Finalized,
}

#[derive(ToSchema, Serialize)]
struct Verification {
    status: TransactionStatus,
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060")]
    tx: String,
    /// 0 until the transaction is in a block.
    #[schema(example = 3)]
    confirmations: i64,
    confirmation_mode: ConfirmationMode,
    /// Null when `confirmation_mode` is `safe` or `finalized`.
    #[schema(example = 12)]
    required_confirmations: Option<i32>,
}

/// A transfer that is in a block but does not count yet.
#[derive(ToSchema, Serialize)]
struct PendingTransaction {
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060")]
    tx: String,
    #[schema(example = 4)]
    log_index: i32,
    #[schema(example = 21500000)]
    block: i64,
    /// Amount in token units.
    #[schema(example = "1.25")]
    amount: String,
    #[schema(example = "USDC")]
    token: String,
    /// Receiving address.
    #[schema(example = "0x3f5CE5FBFe3E9af3971dD833D26bA9b5C936f0bE")]
    address: String,
    /// Token contract or the zero address for the native token.
    #[schema(example = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")]
    contract: String,
    #[schema(example = 3)]
    confirmations: i64,
    confirmation_mode: ConfirmationMode,
    /// Null when `confirmation_mode` is `safe` or `finalized`.
    #[schema(required, example = 12)]
    required_confirmations: Option<i32>,
}

/// `open`: waiting for money. `paid`: the amount was received.
/// `closed`: closed from the dashboard. Deposit accounts are never `paid`.
#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum OrderStatus {
    Open,
    Paid,
    Closed,
}

#[derive(ToSchema, Serialize)]
pub struct ReceivingAddress {
    pub slot: i32,
    pub address: String,
}

#[derive(ToSchema, Serialize)]
struct CancelPayment {
    #[schema(example = "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za")]
    id: String,
}

#[derive(ToSchema, Serialize)]
struct CancelledPayment {
    id: String,
    #[schema(example = "closed")]
    status: String,
}

/// Use `kind` to select the fields for this order.
#[derive(ToSchema, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Order {
    Payment {
        #[serde(flatten)]
        common: OrderDetails,
        /// Checkout deadline. Expiry leaves the payment open for settlement.
        #[schema(required, value_type = Option<String>, format = DateTime)]
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
        /// Amount requested in the order currency.
        amount: String,
        /// Confirmed total from groups that reached their token minimum.
        paid: String,
        /// Accepted shortfall in the order currency.
        tolerance: String,
        /// Whether the customer can combine tokens.
        mixed: bool,
        /// Absolute checkout URL at `/pay/{token}`.
        #[schema(format = "uri")]
        url: String,
    },
    Deposit {
        #[serde(flatten)]
        common: OrderDetails,
        /// Confirmed total including funds still accumulating.
        received: String,
        /// Total credited after minimums and rounding.
        credited: String,
        /// Decimal places per credit.
        credit_precision: i32,
        /// Whether other tokens can be converted into the credit currency.
        convert_other_tokens: bool,
    },
}

#[derive(ToSchema, Serialize)]
pub struct OrderDetails {
    /// `RillPay` ID.
    #[schema(example = "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za")]
    pub id: String,
    /// Your ID.
    #[schema(example = "20261224-001")]
    pub order_id: String,
    #[schema(value_type = OrderStatus)]
    pub status: String,
    /// Currency of the payment or account totals.
    #[schema(example = "USD")]
    pub currency: String,
    /// Assets allowed by this order and any single-token selection.
    #[schema(value_type = Vec<Asset>)]
    pub assets: Vec<Value>,
    /// Already issued receivers, ordered by slot.
    pub addresses: Vec<ReceivingAddress>,
    pub address_limit: i32,
    /// End of a temporary cooldown. Check the address limit separately.
    #[schema(required,value_type=Option<String>,format=DateTime)]
    pub next_address_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Transfers waiting for confirmations.
    #[schema(value_type = Vec<PendingTransaction>)]
    pub pending_transactions: Vec<Value>,
}

#[derive(ToSchema, Serialize)]
struct Asset {
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "USDC")]
    token: String,
    /// Token contract. The zero address stands for the native token.
    #[schema(example = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")]
    contract: String,
    #[schema(example = 6)]
    decimals: i32,
    /// Smallest deposit that is credited on its own, in `token`.
    #[schema(example = "0.01")]
    min_deposit: String,
}

#[derive(ToSchema, Serialize)]
struct Network {
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "Base")]
    name: String,
    #[schema(example = "base")]
    slug: String,
    /// Symbol of the native token, which pays network fees.
    #[schema(example = "ETH")]
    native: String,
    /// Built-in mode for new installations and dashboard resets.
    default_confirmation_mode: ConfirmationMode,
    /// Suggested block count for fixed-depth mode. Ignored when waiting for a block tag.
    #[schema(example = 50)]
    default_confirmations: i32,
    confirmation_mode: ConfirmationMode,
    /// Confirmations a transfer needs now. Null when `confirmation_mode` is `safe` or `finalized`.
    #[schema(example = 50)]
    required_confirmations: Option<i32>,
}

/// Why a transfer needs a manual review.
#[derive(ToSchema, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReason {
    /// The token is not in your assets.
    UnknownAsset,
    /// The token is turned off.
    AssetDisabled,
    /// The order does not accept this token.
    AssetMismatch,
    /// It arrived before the address was assigned to the order.
    BeforeRegistration,
    /// No exchange rate was available.
    Unpriced,
    /// The order was closed before settlement.
    Late,
}

#[derive(OpenApi)]
#[openapi(
    info(title = "RillPay Application API", version = "1.0.0"),
    components(schemas(
        PaymentOption,
        CreatePayment,
        CreateDeposit,
        PaymentLink,
        CancelPayment,
        CancelledPayment,
        ReceivingAddress,
        DepositAccount,
        DepositSession,
        Order,
        OrderDetails,
        OrderStatus,
        PendingTransaction,
        ConfirmationMode,
        AssignAddress,
        crate::payments::checkout::PaymentAddress,
        crate::payments::history::Transaction,
        crate::payments::history::Transactions,
        SettledStatus,
        VerifyTransaction,
        Verification,
        TransactionStatus,
        Asset,
        Network,
        Receipt,
        crate::payments::settlement::Outcome,
        ReviewReason
    ))
)]
struct ApplicationApi;

fn reference_to(schema: &str) -> Value {
    json!({"$ref":format!("#/components/schemas/{schema}")})
}

fn failure(description: &str, codes: &[&str]) -> Value {
    json!({
        "description":description,
        "content":{"application/json":{
            "schema":{
                "type":"object",
                "required":["error"],
                "properties":{"error":{"type":"string","enum":codes}}
            },
            "example":{"error":codes[0]}
        }}
    })
}

fn success(description: &str, schema: &Value) -> Value {
    json!({"description":description,"content":{"application/json":{"schema":schema}}})
}

/// Responses every endpoint shares.
fn responses(success: Value) -> Value {
    let mut limited = failure("Too many requests", &["TOO_MANY_REQUESTS"]);
    limited["headers"] = json!({"Retry-After":{
        "description":"Seconds to wait before the next request",
        "schema":{"type":"integer","minimum":1}
    }});
    json!({
        "200":success,
        "429":limited,
        "500":failure("Unexpected problem in the gateway", &["INTERNAL_ERROR"]),
        "503":failure("Temporarily unavailable. Try again later", &["LIMITER_UNAVAILABLE"])
    })
}

struct Operation {
    path: &'static str,
    method: &'static str,
    id: &'static str,
    tag: &'static str,
    summary: &'static str,
    description: &'static str,
    responses: Value,
}

impl Operation {
    fn describe(self) -> Value {
        json!({
            "operationId":self.id,"tags":[self.tag],"summary":self.summary,
            "description":self.description,"responses":self.responses
        })
    }

    fn public(self, spec: &mut Value) {
        let (path, method) = (self.path, self.method);
        let mut op = self.describe();
        op["security"] = json!([]);
        spec["paths"][path][method] = op;
    }

    fn signed(self, spec: &mut Value) {
        let (path, method) = (self.path, self.method);
        let mut op = self.describe();
        op["responses"]["401"] = failure(
            "The signature is missing, expired, reused or wrong",
            &["UNAUTHORIZED"],
        );
        op["responses"]["403"] = failure(
            "The IP address is not on your allowlist, or the application is turned off",
            &["IP_NOT_ALLOWED", "APPLICATION_DISABLED"],
        );
        op["parameters"] = json!([{"$ref":"#/components/parameters/SignatureInput"}]);
        spec["paths"][path][method] = op;
    }

    /// A signed request with a JSON body and an idempotency key.
    fn write(self, spec: &mut Value, body: &str, example: &Value, codes: &[&str]) {
        let (path, method) = (self.path, self.method);
        self.signed(spec);
        let op = &mut spec["paths"][path][method];
        let codes = [
            &["INVALID_INPUT", "INVALID_CONTENT_TYPE", "INVALID_KEY"],
            codes,
        ]
        .concat();
        op["responses"]["400"] = failure("A value is missing or not allowed", &codes);
        op["responses"]["413"] = json!({"description":"The body is larger than 64 KiB"});
        op["parameters"] = json!([
            {"$ref":"#/components/parameters/IdempotencyKey"},
            {"$ref":"#/components/parameters/ContentDigest"},
            {"$ref":"#/components/parameters/SignatureInput"}
        ]);
        op["requestBody"] = json!({"required":true,"content":{"application/json":{
            "schema":reference_to(body),"example":example
        }}});
    }
}

const AMOUNT: &str = "INVALID_AMOUNT";
const CREATE_ERRORS: &[&str] = &[
    AMOUNT,
    "INVALID_CURRENCY",
    "INVALID_REFERENCE",
    "INVALID_OPTIONS",
    "INVALID_CHAIN",
    "ASSET_DISABLED",
    "AMBIGUOUS_ASSET",
];
const CREATE_CONFLICT: &str = "This order_id already exists, or the idempotency key was used with a different body or endpoint";

fn paths(spec: &mut Value) {
    let created = |schema: &str| {
        let mut all = responses(success("Created", &reference_to(schema)));
        all["409"] = failure(CREATE_CONFLICT, &["CONFLICT"]);
        all
    };
    Operation {
        path: "/api/v1/payments",
        method: "post",
        id: "createPayment",
        tag: "Orders",
        summary: "Create a Payment",
        description: "Collects one amount. Use the returned ID with the signed order and address APIs, or pass the URL to hosted checkout or the payment widget.",
        responses: created("PaymentLink"),
    }
    .write(
        spec,
        "CreatePayment",
        &json!({
            "order_id":"20261224-001","currency":"USD","amount":"100.00","tolerance":"0.50",
            "expires_at":"2030-01-01T12:15:00Z",
            "payment_options":[{"chain_id":8453,"token":"USDC"}]
        }),
        &[CREATE_ERRORS, &["INVALID_REDIRECT_URL", "INVALID_EXPIRES_AT"]].concat(),
    );
    Operation {
        path: "/api/v1/deposits",
        method: "post",
        id: "createDeposit",
        tag: "Orders",
        summary: "Create a Deposit Account",
        description: "Opens an account that accepts any number of transfers. Create one per customer. Each account inherits the application’s current credit currency, precision and conversion policy.",
        responses: created("DepositAccount"),
    }
    .write(
        spec,
        "CreateDeposit",
        &json!({"order_id":"user-105"}),
        CREATE_ERRORS,
    );

    let mut cancelled = responses(success("Payment closed", &reference_to("CancelledPayment")));
    cancelled["404"] = failure("Payment not found", &["NOT_FOUND"]);
    cancelled["409"] = failure("Idempotency key already used", &["CONFLICT"]);
    Operation {
        path: "/api/v1/payment-cancellations",
        method: "post",
        id: "cancelPayment",
        tag: "Orders",
        summary: "Close a Payment",
        description: "Closes an open payment permanently. Transfers still awaiting confirmation go to review. Replay the same idempotency key to retry.",
        responses: cancelled,
    }
    .write(
        spec,
        "CancelPayment",
        &json!({"id":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za"}),
        &["CLOSED"],
    );

    let mut session = responses(success("Widget session", &reference_to("DepositSession")));
    session["404"] = failure("Deposit account not found", &["NOT_FOUND"]);
    session["409"] = failure("Idempotency key already used", &["CONFLICT"]);
    Operation {
        path: "/api/v1/deposit-sessions",
        method: "post",
        id: "createDepositSession",
        tag: "Orders",
        summary: "Create a Deposit Widget Session",
        description: "Embed the returned URL in an iframe. It expires in 15 minutes. Use a fresh idempotency key when reopening.",
        responses: session,
    }
    .write(
        spec,
        "DepositAccount",
        &json!({"id":"dep_4HtNK2wP9xCv7rFm5SqB3yAd"}),
        &["CLOSED"],
    );

    let mut found = responses(success("The order", &reference_to("Order")));
    found["404"] = failure("You have no order with this ID", &["NOT_FOUND"]);
    Operation {
        path: "/api/v1/orders/{id}",
        method: "get",
        id: "getOrder",
        tag: "Orders",
        summary: "Get a Payment or Deposit Account",
        description: "Returns the current state. Totals and pending transactions are read together, so a transfer is never counted twice.",
        responses: found,
    }
    .signed(spec);
    let mut history = responses(success(
        "One page of transactions",
        &reference_to("Transactions"),
    ));
    history["400"] = failure("The cursor is not valid", &["INVALID_CURSOR"]);
    history["404"] = failure("You have no order with this ID", &["NOT_FOUND"]);
    Operation {
        path: "/api/v1/orders/{id}/transactions",
        method: "get",
        id: "listTransactions",
        tag: "Orders",
        summary: "List the Transactions of an Order",
        description: "Every transfer that finished confirming, newest first. Use it to show a deposit history. Transfers that still wait for confirmations are in `pending_transactions` of the order.",
        responses: history,
    }
    .signed(spec);
    for path in ["/api/v1/orders/{id}", "/api/v1/orders/{id}/transactions"] {
        if let Some(parameters) = spec["paths"][path]["get"]["parameters"].as_array_mut() {
            parameters.push(json!({
                "name":"id","in":"path","required":true,"description":"RillPay ID, not your own order_id",
                "schema":{"type":"string"},"example":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za"
            }));
        }
    }
    if let Some(parameters) =
        spec["paths"]["/api/v1/orders/{id}/transactions"]["get"]["parameters"].as_array_mut()
    {
        parameters.push(json!({
            "name":"cursor","in":"query","required":false,
            "description":"`next` from the previous page. The signature covers the URL with this value",
            "schema":{"type":"string"}
        }));
    }

    let mut assigned = responses(success("The address", &reference_to("PaymentAddress")));
    assigned["429"]["content"]["application/json"]["schema"]["properties"]["error"]["enum"] =
        json!(["TOO_MANY_REQUESTS", "TOO_MANY_ADDRESSES"]);
    assigned["404"] = failure("You have no order with this ID", &["NOT_FOUND"]);
    assigned["503"] = failure(
        "The network or a gateway service is temporarily unavailable. Try again later",
        &[
            "NETWORK_UNAVAILABLE",
            "RPC_ERROR",
            "NO_HEALTHY_RPC",
            "RATE_UNAVAILABLE",
            "LIMITER_UNAVAILABLE",
        ],
    );
    Operation {
        path: "/api/v1/addresses",
        method: "post",
        id: "assignAddress",
        tag: "Orders",
        summary: "Get an Address",
        description: "Returns the address for one asset in your own payment or deposit interface. The same order, asset and slot always return the same address with current amounts.\n\nThis response is not stored with the idempotency key. Use the same slot to refresh an expired payment rate. Slot 2 is available immediately. Later additions require a 10-minute wait. Payments allow 3 addresses total. Deposits allow 10 total and 3 additions per rolling 24 hours. Each application can generate 120 addresses per minute. Each order allows 40 requests for new addresses or quotes per minute.",
        responses: assigned,
    }
    .write(
        spec,
        "AssignAddress",
        &json!({"id":"dep_4HtNK2wP9xCv7rFm5SqB3yAd","chain_id":8453,"token":"USDC"}),
        &[
            "CLOSED",
            "INVALID_CHAIN",
            "INVALID_CURRENCY",
            "INVALID_ADDRESS",
            "INVALID_SLOT",
            "INVALID_CLIENT_IP",
            "ADDRESS_LIMIT",
            "ASSET_DISABLED",
            "AMBIGUOUS_ASSET",
        ],
    );

    let mut verified = responses(success(
        "State of the transaction",
        &reference_to("Verification"),
    ));
    verified["404"] = failure("You have no order with this ID", &["NOT_FOUND"]);
    verified["409"] = failure(
        "The idempotency key was used with a different body or endpoint",
        &["CONFLICT"],
    );
    verified["503"] = failure(
        "The network or a gateway service is temporarily unavailable. Try again later",
        &[
            "NETWORK_UNAVAILABLE",
            "RPC_ERROR",
            "NO_HEALTHY_RPC",
            "CHAIN_REORG",
            "RATE_UNAVAILABLE",
            "LIMITER_UNAVAILABLE",
        ],
    );
    Operation {
        path: "/api/v1/transactions",
        method: "post",
        id: "verifyTransaction",
        tag: "Orders",
        summary: "Check a Transaction",
        description: "Looks up a transaction now instead of waiting for the next scan. RillPay finds transfers by itself, so you need this only when a customer reports a missing payment.\n\nThe response is stored with the idempotency key. Read the order to follow the confirmations, or use a new key to check again.",
        responses: verified,
    }
    .write(
        spec,
        "VerifyTransaction",
        &json!({
            "id":"pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za","chain_id":8453,
            "tx":"0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060"
        }),
        &["INVALID_TX", "INVALID_CHAIN", "TX_NOT_FOUND", "TX_FAILED", "TX_MISMATCH"],
    );

    for (path, id, summary, description, schema) in [
        (
            "/api/v1/networks",
            "listNetworks",
            "List Networks",
            "Every supported network with its confirmation rule.",
            "Network",
        ),
        (
            "/api/v1/assets",
            "listAssets",
            "List Assets",
            "Every enabled token. Use `chain_id` and `token` in `payment_options`.",
            "Asset",
        ),
    ] {
        let list = json!({"type":"array","items":reference_to(schema)});
        Operation {
            path,
            method: "get",
            id,
            tag: "Catalog",
            summary,
            description,
            responses: responses(success("The full list", &list)),
        }
        .public(spec);
    }
}

fn webhooks(spec: &mut Value) {
    let header = |name: &str, description: &str, example: &str| {
        json!({
            "name":name,"in":"header","required":true,"description":description,
            "schema":{"type":"string"},"example":example
        })
    };
    let headers = json!([
        header(
            "webhook-id",
            "ID of the event, the same on every attempt",
            "evt_7Kq2M9xD4rTa8YpV3cNb6FsH"
        ),
        header(
            "webhook-timestamp",
            "Unix time of this attempt",
            "1798070400"
        ),
        header(
            "webhook-signature",
            "`v1,` and the Base64 HMAC-SHA256",
            "v1,<signature>"
        ),
        header("webhook-version", "Version of this format", "1"),
    ]);
    for (event, summary, description) in [
        (
            "payment.partial",
            "Part of a Payment Arrived",
            "A transfer was confirmed or a lower minimum released funds. The payment remains open. Funds accumulating below the minimum leave `paid` unchanged.",
        ),
        (
            "payment.paid",
            "A Payment Is Complete",
            "The qualifying total reached the amount, less the tolerance. Deliver the goods now.",
        ),
        (
            "payment.excess",
            "More Money Arrived After Payment",
            "A transfer was confirmed for a payment that was already paid. Decide whether to refund it.",
        ),
        (
            "payment.review",
            "A Transfer Needs a Review",
            "Money arrived for a payment or deposit account but was not counted. `reason` says why. `credit` and `credit_id` are null.",
        ),
        (
            "deposit.accumulated",
            "A Deposit Is Accumulating",
            "A transfer is waiting for its token minimum or a full credit unit. `credit` and `credit_id` are null.",
        ),
        (
            "deposit.credited",
            "A Deposit Was Credited",
            "Add `credit` to the customer balance, once per `credit_id`. It can include earlier qualifying deposits and fractional remainders on the account.",
        ),
    ] {
        spec["webhooks"][event]["post"] = json!({
            "operationId":event.replace('.', "_"),"tags":["Webhooks"],
            "summary":summary,"description":description,"security":[],"parameters":headers,
            "requestBody":{"required":true,"content":{"application/json":{"schema":reference_to("WebhookEvent")}}},
            "responses":{"2XX":{"description":"Received. Any other answer is retried"}}
        });
    }
}

pub(crate) fn document() -> Value {
    let mut spec = json!(ApplicationApi::openapi());
    spec["info"]["description"] = json!(include_str!("../../resources/application-api.md"));
    spec["servers"] = json!([{"url":"/","description":"Current RillPay instance"}]);
    spec["tags"] = json!([
        {"name":"Orders","description":"Payments and deposit accounts."},
        {"name":"Catalog","description":"Networks and assets. These endpoints need no signature."},
        {"name":"Webhooks","description":"Events RillPay sends to your HTTPS address."}
    ]);
    spec["security"] = json!([{"signature":[]}]);
    spec["components"]["securitySchemes"] = json!({"signature":{
        "type":"apiKey","in":"header","name":"Signature",
        "description":"RFC 9421 signature with HMAC-SHA256: `sig1=:<Base64>:`. See \"Sign a request\"."
    }});
    spec["components"]["parameters"] = json!({
        "SignatureInput":{
            "name":"Signature-Input","in":"header","required":true,
            "description":"Signed components and the parameters `created`, `nonce`, `alg` and `keyid`. Use the application ID as `keyid`.",
            "schema":{"type":"string"}
        },
        "ContentDigest":{
            "name":"Content-Digest","in":"header","required":true,
            "description":"SHA-256 of the exact body bytes: `sha-256=:<Base64>:`.",
            "schema":{"type":"string"}
        },
        "IdempotencyKey":{
            "name":"Idempotency-Key","in":"header","required":true,
            "description":"Your unique key for this request. Send the same key and body to retry.",
            "schema":{"type":"string","minLength":1,"maxLength":128},
            "example":"order-20261224-001"
        }
    });
    paths(&mut spec);
    webhooks(&mut spec);
    spec
}
pub async fn schema() -> Json<Value> {
    Json(document())
}
pub async fn reference() -> Html<String> {
    Html(Scalar::new(document()).to_html())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn references(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    match value.as_str() {
                        Some(target) if key == "$ref" => found.push(target.to_owned()),
                        _ => references(value, found),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| references(item, found)),
            _ => {}
        }
    }

    #[test]
    fn every_reference_resolves_and_every_schema_is_used() {
        let spec = document();
        let mut found = vec![];
        references(&spec, &mut found);
        for target in &found {
            assert!(
                spec.pointer(target.trim_start_matches('#')).is_some(),
                "{target}"
            );
        }
        for name in spec["components"]["schemas"].as_object().unwrap().keys() {
            let target = format!("#/components/schemas/{name}");
            assert!(found.contains(&target), "{name} is not used");
        }
    }

    #[test]
    fn deposit_creation_accepts_only_application_managed_terms() {
        let spec = document();
        let schema = &spec["components"]["schemas"]["CreateDeposit"];
        assert_eq!(schema["additionalProperties"], false);
        let mut request = json!({
            "order_id": "customer-1",
            "payment_options": [{"chain_id": 1, "token": "ETH"}]
        });
        assert!(serde_json::from_value::<CreateDeposit>(request.clone()).is_ok());
        for key in ["currency", "amount", "mixed", "fiat", "deposit_precision"] {
            assert!(schema["properties"].get(key).is_none());
            request[key] = Value::Null;
            assert!(serde_json::from_value::<CreateDeposit>(request.clone()).is_err());
            request.as_object_mut().unwrap().remove(key);
        }
    }

    #[test]
    fn webhooks_cover_every_event_type() {
        let spec = document();
        let mut documented: Vec<_> = spec["webhooks"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mut sent: Vec<String> =
            serde_json::from_value(spec["components"]["schemas"]["EventType"]["enum"].clone())
                .unwrap();
        documented.sort();
        sent.sort();
        assert_eq!(documented, sent);
    }
}
