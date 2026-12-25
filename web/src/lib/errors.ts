import { toast } from "sonner";
import { t } from "@/i18n";

const unreachable = "The network is not responding. Try again in a moment.";
const verification = "Complete the verification and try again.";
const explanations: Record<string, string> = {
  "Service Unavailable": "The service is unavailable. Try again in a moment.",
  LIMITER_UNAVAILABLE: "The service is unavailable. Try again in a moment.",
  UNAUTHORIZED: "Your session has expired. Sign in again.",
  FORBIDDEN: "Your role does not allow this.",
  NOT_FOUND: "Not found. Check the link or refresh the page.",
  CONFLICT: "This conflicts with an existing record.",
  APPLICATION_DISABLED:
    "Payments are turned off for this application. Do not send funds.",
  INVALID_CURSOR: "This page of the list is not available. Clear the filter.",
  CLOSED: "This order is already closed.",
  TOO_MANY_REQUESTS: "Too many requests. Wait a minute and try again.",
  LOGIN_FAILED: "Sign-in failed. Check your username, password and code.",
  INCORRECT_PASSWORD: "The current password is incorrect.",
  PASSWORD_MISMATCH: "The new passwords do not match.",
  INVALID_CODE:
    "That code is incorrect or was already used. Enter the next code your app shows.",
  SETUP_EXPIRED: "This setup has expired. Cancel and start again.",
  INVALID_PASSKEY_NAME: "Enter a name of up to 64 characters.",
  PASSKEY_LIMIT:
    "You have reached the passkey limit. Delete one to add another.",
  CAPTCHA_REQUIRED: verification,
  CAPTCHA_FAILED: verification,
  RATE_UNAVAILABLE:
    "No exchange rate is available for this asset. Try again or choose another asset.",
  INVALID_DESTINATION: "Check the treasury wallet addresses.",
  REVERTED: "The transaction reverted. Check the asset and wallet settings.",
  ASSET_NOT_ALLOWED: "Approve this asset in WalletRegistry before enabling it.",
  ASSET_DISABLED: "This asset is no longer accepted. Choose another asset.",
  RPC_ERROR: unreachable,
  CHAIN_REORG: unreachable,
  NETWORK_UNAVAILABLE: unreachable,
  NO_HEALTHY_RPC: unreachable,
  INVALID_AMOUNT: "Enter a valid amount.",
  INVALID_CURRENCY: "Enter a valid currency code.",
  INVALID_REFERENCE: "Enter a reference of up to 128 bytes.",
  INVALID_WEBHOOK: "Enter a valid webhook URL.",
  INVALID_ADDRESS: "Enter a valid address.",
  INVALID_RPC_URL: "Enter a valid HTTPS or WSS endpoint.",
  INVALID_INPUT: "Check the values and try again.",
  INVALID_HOST_PATTERN:
    "Use only letters, digits, dots and hyphens, with at least 3 characters per line.",
  SINGLE_ENDPOINT_REQUIRED:
    "Add one endpoint at a time when you set an API key or use it for payments.",
  RPC_HOST_BLOCKED: "This host is on the blocklist.",
  RPC_ROLE_UNSUPPORTED:
    "Endpoints added on this network can only be monitored.",
  RPC_HTTPS_REQUIRED: "Only HTTPS endpoints can be used for payments.",
  RPC_WSS_REQUIRED: "Real-time subscriptions require a WSS endpoint.",
  RPC_SUBSCRIPTION_FAILED:
    "Could not subscribe to new blocks on this network. Check the endpoint and API key.",
  RPC_SENDER_REQUIRED:
    "Keep at least one imported endpoint enabled for Payments to broadcast transactions.",
  RPC_QUORUM_REQUIRED:
    "Enable another independent provider first. Payment verification requires two providers.",
  RPC_ADMISSION_FAILED:
    "This endpoint does not return the RillPay contracts correctly, so it cannot be used for payments.",
  RPC_UNREACHABLE: "The endpoint did not answer in time.",
  RPC_HEIGHT_MISMATCH:
    "This endpoint is on a different block height than the others.",
  WRONG_CHAIN: "This endpoint serves a different network.",
  INVALID_IP_ALLOWLIST: "Invalid IP Allowlist",
  INVALID_RANGE: "Invalid Range",
  NO_BALANCE: "This address has no balance to sweep.",
  SIGNER_UNAVAILABLE:
    "The gateway has no key for the fee wallet, so it cannot sweep.",
  INSUFFICIENT_GAS: "The fee wallet does not have enough native tokens.",
  ADDRESS_LIMIT: "This order has reached its address limit.",
  TOO_MANY_ADDRESSES: "Please wait before adding another address.",
};
export function explain(error: unknown) {
  if (!(error instanceof Error)) return t("Request Failed");
  if (error.name === "NotAllowedError")
    return t("The request was cancelled or not allowed.");
  if (error.name === "InvalidStateError")
    return t("This device already has a passkey for your account.");
  if (error instanceof TypeError)
    return t("Could not connect. Check your connection and try again.");
  const known = explanations[error.message];
  return known ? t(known) : t("Request Failed");
}
export function report(error: unknown) {
  toast.error(explain(error));
}
