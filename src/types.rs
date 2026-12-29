use crate::{error::ErrorCode, shared};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeSet, fmt};

/// Effective set of applications an authenticated dashboard user may access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppScope {
    All,
    Selected(BTreeSet<String>),
}

impl AppScope {
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn allows(&self, application_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Selected(ids) => ids.contains(application_id),
        }
    }

    pub fn ids(&self) -> Vec<String> {
        match self {
            Self::All => Vec::new(),
            Self::Selected(ids) => ids.iter().cloned().collect(),
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::All, rhs) => rhs.clone(),
            (lhs, Self::All) => lhs.clone(),
            (Self::Selected(a), Self::Selected(b)) => {
                Self::Selected(a.intersection(b).cloned().collect())
            }
        }
    }

    /// Returns `true` if every application allowed by `other` is also allowed by `self`.
    pub fn contains_scope(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::All, _) => true,
            (Self::Selected(_), Self::All) => false,
            (Self::Selected(a), Self::Selected(b)) => b.is_subset(a),
        }
    }
}

/// How the current admin request authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMethod {
    Session,
    ApiKey { id: String },
}

/// Authenticated dashboard user returned by `identity::authenticate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthUser {
    pub name: String,
    pub role: String,
    pub role_display_name: String,
    pub parent_name: Option<String>,
    pub all_applications: bool,
    pub application_ids: Vec<String>,
    pub permissions: Vec<String>,
    pub can_create_independent_users: bool,
    #[serde(skip)]
    pub app_scope: AppScope,
    #[serde(skip)]
    pub principal_scopes: Vec<String>,
    #[serde(skip)]
    pub auth_method: AuthMethod,
}

impl AuthUser {
    pub fn can(&self, resource: &str, action: &str) -> bool {
        crate::identity::rbac::grants(&self.permissions, resource, action)
    }

    pub fn can_access_app(&self, application_id: &str) -> bool {
        self.app_scope.allows(application_id)
    }

    /// Independent root owner with unrestricted `*:*` authority (not a narrowed API key).
    pub fn is_full_owner(&self) -> bool {
        self.can_create_independent_users
    }

    pub fn default_application(&self) -> Option<&str> {
        if self.all_applications
            || self
                .application_ids
                .iter()
                .any(|id| id == shared::DEFAULT_APPLICATION)
        {
            Some(shared::DEFAULT_APPLICATION)
        } else {
            self.application_ids.first().map(String::as_str)
        }
    }

    pub fn api_key_id(&self) -> Option<&str> {
        match &self.auth_method {
            AuthMethod::ApiKey { id } => Some(id.as_str()),
            AuthMethod::Session => None,
        }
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
    fn validates_ids_and_app_scopes() {
        assert!(ApplicationId::parse("default").is_ok());
        assert!(ApplicationId::parse(shared::id("app")).is_ok());
        assert!(ApplicationId::parse("bad").is_err());

        assert!(OrderId::parse(shared::id("pay")).is_ok());
        assert!(OrderId::parse(shared::id("dep")).is_ok());
        assert!(OrderId::parse(shared::id("app")).is_err());

        let all = AppScope::All;
        let ab = AppScope::Selected(BTreeSet::from(["a".into(), "b".into()]));
        let bc = AppScope::Selected(BTreeSet::from(["b".into(), "c".into()]));
        let b = AppScope::Selected(BTreeSet::from(["b".into()]));
        assert_eq!(all.intersect(&ab), ab);
        assert_eq!(ab.intersect(&bc), b);
        assert!(all.contains_scope(&ab));
        assert!(!ab.contains_scope(&all));
        assert!(ab.contains_scope(&b));
        assert!(!b.contains_scope(&ab));
    }
}
