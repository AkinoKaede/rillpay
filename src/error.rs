use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Structured gateway error codes mapped directly to HTTP status codes.
///
/// Using an explicit enum keeps HTTP status mapping, error serialization and
/// documentation in one place instead of guessing from formatted strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.as_str())]
pub enum ErrorCode {
    Unauthorized,
    LoginFailed,
    TotpRequired,
    Forbidden,
    IpNotAllowed,
    ApplicationDisabled,
    NotFound,
    Conflict,
    InvalidInput,
    InvalidAmount,
    InvalidCurrency,
    InvalidReference,
    InvalidOptions,
    InvalidChain,
    InvalidAddress,
    InvalidCursor,
    InvalidMode,
    InvalidRange,
    InvalidTimezone,
    InvalidRole,
    InvalidRoleName,
    InvalidPermission,
    InvalidScope,
    InvalidKeyExpiry,
    CannotChangeOwnRole,
    LastPasswordOwnerRequired,
    SubuserOwnerForbidden,
    RoleArchived,
    BuiltinRoleImmutable,
    ApiKeyDisabled,
    InvalidWebhook,
    InvalidUsername,
    InvalidCode,
    InvalidKey,
    InvalidContentType,
    InvalidRedirectUrl,
    InvalidExpiresAt,
    InvalidHostPattern,
    InvalidIpAllowlist,
    InvalidPrecision,
    InvalidDecimals,
    InvalidSlot,
    InvalidTx,
    InvalidTransaction,
    InvalidPasskeyName,
    InvalidRpcUrl,
    IncorrectPassword,
    AssetDisabled,
    AssetNotAllowed,
    AmbiguousAsset,
    AddressLimit,
    AddressMismatch,
    TooManyAddresses,
    PasskeyLimit,
    Closed,
    SymbolMismatch,
    SingleEndpointRequired,
    RpcHostBlocked,
    RpcHttpsRequired,
    RpcWssRequired,
    RpcRoleUnsupported,
    RpcAdmissionFailed,
    RpcUnreachable,
    RpcQuorumRequired,
    RpcSenderRequired,
    RpcSubscriptionFailed,
    RpcHeightMismatch,
    RpcDisagreement,
    RpcError,
    RateUnavailable,
    NetworkUnavailable,
    NoHealthyRpc,
    ChainReorg,
    LimiterUnavailable,
    NoBalance,
    NoConfig,
    InvalidDestination,
    TxMismatch,
    TxNotFound,
    TxFailed,
    Reverted,
    ReceiptPending,
    InsufficientGas,
    ReviewChanged,
    ReviewResolved,
    CaptchaRequired,
    CaptchaFailed,
    InternalError,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "UNAUTHORIZED",
            Self::LoginFailed => "LOGIN_FAILED",
            Self::TotpRequired => "TOTP_REQUIRED",
            Self::Forbidden => "FORBIDDEN",
            Self::IpNotAllowed => "IP_NOT_ALLOWED",
            Self::ApplicationDisabled => "APPLICATION_DISABLED",
            Self::NotFound => "NOT_FOUND",
            Self::Conflict => "CONFLICT",
            Self::InvalidInput => "INVALID_INPUT",
            Self::InvalidAmount => "INVALID_AMOUNT",
            Self::InvalidCurrency => "INVALID_CURRENCY",
            Self::InvalidReference => "INVALID_REFERENCE",
            Self::InvalidOptions => "INVALID_OPTIONS",
            Self::InvalidChain => "INVALID_CHAIN",
            Self::InvalidAddress => "INVALID_ADDRESS",
            Self::InvalidCursor => "INVALID_CURSOR",
            Self::InvalidMode => "INVALID_MODE",
            Self::InvalidRange => "INVALID_RANGE",
            Self::InvalidTimezone => "INVALID_TIMEZONE",
            Self::InvalidRole => "INVALID_ROLE",
            Self::InvalidRoleName => "INVALID_ROLE_NAME",
            Self::InvalidPermission => "INVALID_PERMISSION",
            Self::InvalidScope => "INVALID_SCOPE",
            Self::InvalidKeyExpiry => "INVALID_KEY_EXPIRY",
            Self::CannotChangeOwnRole => "CANNOT_CHANGE_OWN_ROLE",
            Self::LastPasswordOwnerRequired => "LAST_PASSWORD_OWNER_REQUIRED",
            Self::SubuserOwnerForbidden => "SUBUSER_OWNER_FORBIDDEN",
            Self::RoleArchived => "ROLE_ARCHIVED",
            Self::BuiltinRoleImmutable => "BUILTIN_ROLE_IMMUTABLE",
            Self::ApiKeyDisabled => "API_KEY_DISABLED",
            Self::InvalidWebhook => "INVALID_WEBHOOK",
            Self::InvalidUsername => "INVALID_USERNAME",
            Self::InvalidCode => "INVALID_CODE",
            Self::InvalidKey => "INVALID_KEY",
            Self::InvalidContentType => "INVALID_CONTENT_TYPE",
            Self::InvalidRedirectUrl => "INVALID_REDIRECT_URL",
            Self::InvalidExpiresAt => "INVALID_EXPIRES_AT",
            Self::InvalidHostPattern => "INVALID_HOST_PATTERN",
            Self::InvalidIpAllowlist => "INVALID_IP_ALLOWLIST",
            Self::InvalidPrecision => "INVALID_PRECISION",
            Self::InvalidDecimals => "INVALID_DECIMALS",
            Self::InvalidSlot => "INVALID_SLOT",
            Self::InvalidTx => "INVALID_TX",
            Self::InvalidTransaction => "INVALID_TRANSACTION",
            Self::InvalidPasskeyName => "INVALID_PASSKEY_NAME",
            Self::InvalidRpcUrl => "INVALID_RPC_URL",
            Self::IncorrectPassword => "INCORRECT_PASSWORD",
            Self::AssetDisabled => "ASSET_DISABLED",
            Self::AssetNotAllowed => "ASSET_NOT_ALLOWED",
            Self::AmbiguousAsset => "AMBIGUOUS_ASSET",
            Self::AddressLimit => "ADDRESS_LIMIT",
            Self::AddressMismatch => "ADDRESS_MISMATCH",
            Self::TooManyAddresses => "TOO_MANY_ADDRESSES",
            Self::PasskeyLimit => "PASSKEY_LIMIT",
            Self::Closed => "CLOSED",
            Self::SymbolMismatch => "SYMBOL_MISMATCH",
            Self::SingleEndpointRequired => "SINGLE_ENDPOINT_REQUIRED",
            Self::RpcHostBlocked => "RPC_HOST_BLOCKED",
            Self::RpcHttpsRequired => "RPC_HTTPS_REQUIRED",
            Self::RpcWssRequired => "RPC_WSS_REQUIRED",
            Self::RpcRoleUnsupported => "RPC_ROLE_UNSUPPORTED",
            Self::RpcAdmissionFailed => "RPC_ADMISSION_FAILED",
            Self::RpcUnreachable => "RPC_UNREACHABLE",
            Self::RpcQuorumRequired => "RPC_QUORUM_REQUIRED",
            Self::RpcSenderRequired => "RPC_SENDER_REQUIRED",
            Self::RpcSubscriptionFailed => "RPC_SUBSCRIPTION_FAILED",
            Self::RpcHeightMismatch => "RPC_HEIGHT_MISMATCH",
            Self::RpcDisagreement => "RPC_DISAGREEMENT",
            Self::RpcError => "RPC_ERROR",
            Self::RateUnavailable => "RATE_UNAVAILABLE",
            Self::NetworkUnavailable => "NETWORK_UNAVAILABLE",
            Self::NoHealthyRpc => "NO_HEALTHY_RPC",
            Self::ChainReorg => "CHAIN_REORG",
            Self::LimiterUnavailable => "LIMITER_UNAVAILABLE",
            Self::NoBalance => "NO_BALANCE",
            Self::NoConfig => "NO_CONFIG",
            Self::InvalidDestination => "INVALID_DESTINATION",
            Self::TxMismatch => "TX_MISMATCH",
            Self::TxNotFound => "TX_NOT_FOUND",
            Self::TxFailed => "TX_FAILED",
            Self::Reverted => "REVERTED",
            Self::ReceiptPending => "RECEIPT_PENDING",
            Self::InsufficientGas => "INSUFFICIENT_GAS",
            Self::ReviewChanged => "REVIEW_CHANGED",
            Self::ReviewResolved => "REVIEW_RESOLVED",
            Self::CaptchaRequired => "CAPTCHA_REQUIRED",
            Self::CaptchaFailed => "CAPTCHA_FAILED",
            Self::InternalError => "INTERNAL_ERROR",
        }
    }

    /// Public wire code returned to HTTP clients.
    pub const fn public_code(self) -> &'static str {
        match self {
            Self::RpcDisagreement => "RPC_ERROR",
            _ => self.as_str(),
        }
    }

    pub const fn status(self) -> StatusCode {
        match self {
            Self::Unauthorized | Self::LoginFailed | Self::TotpRequired => StatusCode::UNAUTHORIZED,
            Self::Forbidden
            | Self::IpNotAllowed
            | Self::ApplicationDisabled
            | Self::SubuserOwnerForbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict
            | Self::CannotChangeOwnRole
            | Self::LastPasswordOwnerRequired
            | Self::RoleArchived
            | Self::BuiltinRoleImmutable
            | Self::ApiKeyDisabled => StatusCode::CONFLICT,
            Self::RpcDisagreement
            | Self::RateUnavailable
            | Self::NetworkUnavailable
            | Self::NoHealthyRpc
            | Self::RpcError
            | Self::ChainReorg
            | Self::LimiterUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::InternalError => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        Some(match raw {
            "UNAUTHORIZED" => Self::Unauthorized,
            "LOGIN_FAILED" => Self::LoginFailed,
            "TOTP_REQUIRED" => Self::TotpRequired,
            "FORBIDDEN" => Self::Forbidden,
            "IP_NOT_ALLOWED" => Self::IpNotAllowed,
            "APPLICATION_DISABLED" => Self::ApplicationDisabled,
            "NOT_FOUND" => Self::NotFound,
            "CONFLICT" => Self::Conflict,
            "INVALID_INPUT" => Self::InvalidInput,
            "INVALID_AMOUNT" => Self::InvalidAmount,
            "INVALID_CURRENCY" => Self::InvalidCurrency,
            "INVALID_REFERENCE" => Self::InvalidReference,
            "INVALID_OPTIONS" => Self::InvalidOptions,
            "INVALID_CHAIN" => Self::InvalidChain,
            "INVALID_ADDRESS" => Self::InvalidAddress,
            "INVALID_CURSOR" => Self::InvalidCursor,
            "INVALID_MODE" => Self::InvalidMode,
            "INVALID_RANGE" => Self::InvalidRange,
            "INVALID_TIMEZONE" => Self::InvalidTimezone,
            "INVALID_ROLE" => Self::InvalidRole,
            "INVALID_ROLE_NAME" => Self::InvalidRoleName,
            "INVALID_PERMISSION" => Self::InvalidPermission,
            "INVALID_SCOPE" => Self::InvalidScope,
            "INVALID_KEY_EXPIRY" => Self::InvalidKeyExpiry,
            "CANNOT_CHANGE_OWN_ROLE" => Self::CannotChangeOwnRole,
            "LAST_PASSWORD_OWNER_REQUIRED" => Self::LastPasswordOwnerRequired,
            "SUBUSER_OWNER_FORBIDDEN" => Self::SubuserOwnerForbidden,
            "ROLE_ARCHIVED" => Self::RoleArchived,
            "BUILTIN_ROLE_IMMUTABLE" => Self::BuiltinRoleImmutable,
            "API_KEY_DISABLED" => Self::ApiKeyDisabled,
            "INVALID_WEBHOOK" => Self::InvalidWebhook,
            "INVALID_USERNAME" => Self::InvalidUsername,
            "INVALID_CODE" => Self::InvalidCode,
            "INVALID_KEY" => Self::InvalidKey,
            "INVALID_CONTENT_TYPE" => Self::InvalidContentType,
            "INVALID_REDIRECT_URL" => Self::InvalidRedirectUrl,
            "INVALID_EXPIRES_AT" => Self::InvalidExpiresAt,
            "INVALID_HOST_PATTERN" => Self::InvalidHostPattern,
            "INVALID_IP_ALLOWLIST" => Self::InvalidIpAllowlist,
            "INVALID_PRECISION" => Self::InvalidPrecision,
            "INVALID_DECIMALS" => Self::InvalidDecimals,
            "INVALID_SLOT" => Self::InvalidSlot,
            "INVALID_TX" => Self::InvalidTx,
            "INVALID_TRANSACTION" => Self::InvalidTransaction,
            "INVALID_PASSKEY_NAME" => Self::InvalidPasskeyName,
            "INVALID_RPC_URL" => Self::InvalidRpcUrl,
            "INCORRECT_PASSWORD" => Self::IncorrectPassword,
            "ASSET_DISABLED" => Self::AssetDisabled,
            "ASSET_NOT_ALLOWED" => Self::AssetNotAllowed,
            "AMBIGUOUS_ASSET" => Self::AmbiguousAsset,
            "ADDRESS_LIMIT" => Self::AddressLimit,
            "ADDRESS_MISMATCH" => Self::AddressMismatch,
            "TOO_MANY_ADDRESSES" => Self::TooManyAddresses,
            "PASSKEY_LIMIT" => Self::PasskeyLimit,
            "CLOSED" => Self::Closed,
            "SYMBOL_MISMATCH" => Self::SymbolMismatch,
            "SINGLE_ENDPOINT_REQUIRED" => Self::SingleEndpointRequired,
            "RPC_HOST_BLOCKED" => Self::RpcHostBlocked,
            "RPC_HTTPS_REQUIRED" => Self::RpcHttpsRequired,
            "RPC_WSS_REQUIRED" => Self::RpcWssRequired,
            "RPC_ROLE_UNSUPPORTED" => Self::RpcRoleUnsupported,
            "RPC_ADMISSION_FAILED" => Self::RpcAdmissionFailed,
            "RPC_UNREACHABLE" => Self::RpcUnreachable,
            "RPC_QUORUM_REQUIRED" => Self::RpcQuorumRequired,
            "RPC_SENDER_REQUIRED" => Self::RpcSenderRequired,
            "RPC_SUBSCRIPTION_FAILED" => Self::RpcSubscriptionFailed,
            "RPC_HEIGHT_MISMATCH" => Self::RpcHeightMismatch,
            "RPC_DISAGREEMENT" => Self::RpcDisagreement,
            "RPC_ERROR" => Self::RpcError,
            "RATE_UNAVAILABLE" => Self::RateUnavailable,
            "NETWORK_UNAVAILABLE" => Self::NetworkUnavailable,
            "NO_HEALTHY_RPC" => Self::NoHealthyRpc,
            "CHAIN_REORG" => Self::ChainReorg,
            "LIMITER_UNAVAILABLE" => Self::LimiterUnavailable,
            "NO_BALANCE" => Self::NoBalance,
            "NO_CONFIG" => Self::NoConfig,
            "INVALID_DESTINATION" => Self::InvalidDestination,
            "TX_MISMATCH" => Self::TxMismatch,
            "TX_NOT_FOUND" => Self::TxNotFound,
            "TX_FAILED" => Self::TxFailed,
            "REVERTED" => Self::Reverted,
            "RECEIPT_PENDING" => Self::ReceiptPending,
            "INSUFFICIENT_GAS" => Self::InsufficientGas,
            "REVIEW_CHANGED" => Self::ReviewChanged,
            "REVIEW_RESOLVED" => Self::ReviewResolved,
            "CAPTCHA_REQUIRED" => Self::CaptchaRequired,
            "CAPTCHA_FAILED" => Self::CaptchaFailed,
            "INTERNAL_ERROR" => Self::InternalError,
            _ => return None,
        })
    }
}

impl IntoResponse for ErrorCode {
    fn into_response(self) -> Response {
        (self.status(), Json(json!({ "error": self.public_code() }))).into_response()
    }
}

/// Convert any `anyhow::Error` into an HTTP response, preferring structured
/// `Limited` / `ErrorCode` values in the error chain before falling back to
/// known uppercase codes.
pub fn into_http_response(err: anyhow::Error) -> Response {
    if let Some(limit) = err.downcast_ref::<crate::limits::Limited>() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", limit.seconds.to_string())],
            Json(json!({ "error": limit.code })),
        )
            .into_response();
    }
    if let Some(code) = err.downcast_ref::<ErrorCode>() {
        if *code == ErrorCode::LimiterUnavailable {
            tracing::error!(error = ?err, "Rate limiter unavailable");
        }
        return (*code).into_response();
    }
    let msg = err.to_string();
    if let Some(code) = ErrorCode::from_code(&msg) {
        if code == ErrorCode::LimiterUnavailable {
            tracing::error!(error = ?err, "Rate limiter unavailable");
        }
        return code.into_response();
    }
    if !msg.is_empty() && msg.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
    }
    tracing::error!(error = %err, "Request failed");
    ErrorCode::InternalError.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_round_trips_and_maps_status() {
        for code in [
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
            ErrorCode::Conflict,
            ErrorCode::RpcDisagreement,
            ErrorCode::InvalidInput,
            ErrorCode::InternalError,
        ] {
            assert_eq!(ErrorCode::from_code(code.as_str()), Some(code));
        }
        assert_eq!(ErrorCode::RpcDisagreement.public_code(), "RPC_ERROR");
        assert_eq!(
            ErrorCode::RpcDisagreement.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(ErrorCode::Unauthorized.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(ErrorCode::InvalidInput.status(), StatusCode::BAD_REQUEST);
    }
}
