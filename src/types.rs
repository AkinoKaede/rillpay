use crate::{error::ErrorCode, shared};
use serde::{Deserialize, Deserializer, Serialize};
use std::{fmt, str::FromStr};

/// Dashboard user roles enforced by Casbin policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Operator,
    Viewer,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Operator => "operator",
            Self::Viewer => "viewer",
        }
    }

    pub const fn is_owner(self) -> bool {
        matches!(self, Self::Owner)
    }
}

impl FromStr for Role {
    type Err = ErrorCode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "operator" => Ok(Self::Operator),
            "viewer" => Ok(Self::Viewer),
            _ => Err(ErrorCode::InvalidRole),
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Authenticated dashboard user returned by `identity::user`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub name: String,
    pub role: Role,
    pub application_id: Option<String>,
}

impl AuthUser {
    pub fn scope(&self) -> &str {
        self.application_id.as_deref().unwrap_or("")
    }

    pub const fn is_owner(&self) -> bool {
        self.role.is_owner()
    }
}

/// Validated application identifier (`default` or `app_<24 alnum>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct ApplicationId(String);

impl ApplicationId {
    pub fn parse(value: impl Into<String>) -> Result<Self, ErrorCode> {
        let value = value.into();
        if shared::is_application_id(&value) {
            Ok(Self(value))
        } else {
            Err(ErrorCode::NotFound)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ApplicationId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ApplicationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ApplicationId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated order identifier (`pay_<24 alnum>` or `dep_<24 alnum>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct OrderId(String);

impl OrderId {
    pub fn parse(value: impl Into<String>) -> Result<Self, ErrorCode> {
        let value = value.into();
        if shared::is_order_id(&value) {
            Ok(Self(value))
        } else {
            Err(ErrorCode::NotFound)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for OrderId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for OrderId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// Kind of order stored in `orders.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrderKind {
    Payment,
    Deposit,
}

impl OrderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Payment => "payment",
            Self::Deposit => "deposit",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_roles() {
        assert_eq!("owner".parse::<Role>(), Ok(Role::Owner));
        assert_eq!("operator".parse::<Role>(), Ok(Role::Operator));
        assert_eq!("viewer".parse::<Role>(), Ok(Role::Viewer));
        assert!("admin".parse::<Role>().is_err());

        assert!(ApplicationId::parse("default").is_ok());
        assert!(ApplicationId::parse(shared::id("app")).is_ok());
        assert!(ApplicationId::parse("bad").is_err());

        assert!(OrderId::parse(shared::id("pay")).is_ok());
        assert!(OrderId::parse(shared::id("dep")).is_ok());
        assert!(OrderId::parse(shared::id("app")).is_err());
    }
}
