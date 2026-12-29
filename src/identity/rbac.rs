use crate::{
    ErrorCode,
    storage::entity::{role_permissions, roles},
    types::AuthUser,
};
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, EntityTrait, QueryOrder};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

/// Every canonical `<resource>:<action>` permission recognized by RillPay.
pub const ALL_PERMISSIONS: &[(&str, &str)] = &[
    ("dashboard", "read"),
    ("orders", "read"),
    ("orders", "write"),
    ("deposits", "read"),
    ("deposits", "write"),
    ("payments", "read"),
    ("payments", "review"),
    ("sweeps", "read"),
    ("sweeps", "write"),
    ("sweeps", "settings"),
    ("rates", "read"),
    ("rates", "write"),
    ("networks", "read"),
    ("networks", "write"),
    ("assets", "read"),
    ("assets", "write"),
    ("webhooks", "read"),
    ("webhooks", "write"),
    ("applications", "read"),
    ("applications", "write"),
    ("users", "read"),
    ("users", "write"),
    ("roles", "read"),
    ("roles", "write"),
    ("audit-events", "read"),
];

pub const BUILTIN_ROLE_IDS: &[&str] = &["owner", "operator", "viewer"];

pub const MAX_ROLE_PERMISSIONS: usize = 100;

const ROLE_CACHE_TTL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize)]
pub struct PermissionMeta {
    pub id: String,
    pub resource: &'static str,
    pub action: &'static str,
}

pub fn assignable_permission_catalog() -> Vec<PermissionMeta> {
    ALL_PERMISSIONS
        .iter()
        .filter(|(resource, _)| *resource != "roles")
        .map(|(resource, action)| PermissionMeta {
            id: format!("{resource}:{action}"),
            resource,
            action,
        })
        .collect()
}

pub fn full_permission_catalog() -> Vec<PermissionMeta> {
    ALL_PERMISSIONS
        .iter()
        .map(|(resource, action)| PermissionMeta {
            id: format!("{resource}:{action}"),
            resource,
            action,
        })
        .collect()
}

pub fn is_builtin_role(id: &str) -> bool {
    BUILTIN_ROLE_IDS.contains(&id)
}

pub fn builtin_display_name(id: &str) -> Option<&'static str> {
    match id {
        "owner" => Some("Owner"),
        "operator" => Some("Operator"),
        "viewer" => Some("Viewer"),
        _ => None,
    }
}

pub fn builtin_permissions(id: &str) -> Option<Vec<String>> {
    let list: &[&str] = match id {
        "owner" => &["*:*"],
        "operator" => &[
            "dashboard:read",
            "orders:read",
            "orders:write",
            "deposits:read",
            "deposits:write",
            "payments:read",
            "sweeps:read",
            "sweeps:write",
            "rates:read",
            "assets:read",
            "applications:read",
        ],
        "viewer" => &[
            "dashboard:read",
            "orders:read",
            "deposits:read",
            "payments:read",
            "sweeps:read",
            "rates:read",
            "assets:read",
            "applications:read",
        ],
        _ => return None,
    };
    Some(list.iter().map(|s| (*s).to_owned()).collect())
}

pub fn is_valid_permission(permission: &str) -> bool {
    let Some((resource, action)) = permission.split_once(':') else {
        return false;
    };
    ALL_PERMISSIONS
        .iter()
        .any(|(r, a)| *r == resource && *a == action)
}

pub fn is_assignable_custom_permission(permission: &str) -> bool {
    let Some((resource, action)) = permission.split_once(':') else {
        return false;
    };
    if resource == "roles" {
        return false;
    }
    ALL_PERMISSIONS
        .iter()
        .any(|(r, a)| *r == resource && *a == action)
}

pub fn validate_role_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && !is_builtin_role(id)
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            && id
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        ErrorCode::InvalidRole
    );
    Ok(())
}

pub fn validate_display_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    ensure!((1..=100).contains(&count), ErrorCode::InvalidRoleName);
    Ok(trimmed.to_owned())
}

pub fn validate_custom_permissions(permissions: &[String]) -> Result<Vec<String>> {
    ensure!(
        permissions.len() <= MAX_ROLE_PERMISSIONS,
        ErrorCode::InvalidPermission
    );
    let mut normalized = BTreeSet::new();
    for p in permissions {
        ensure!(
            is_assignable_custom_permission(p),
            ErrorCode::InvalidPermission
        );
        normalized.insert(p.clone());
    }
    Ok(normalized.into_iter().collect())
}

pub fn validate_api_key_scopes(scopes: &[String]) -> Result<Vec<String>> {
    ensure!(
        !scopes.is_empty() && scopes.len() <= MAX_ROLE_PERMISSIONS,
        ErrorCode::InvalidScope
    );
    let mut normalized = BTreeSet::new();
    for scope in scopes {
        if scope == "*" || scope == "*:*" {
            normalized.insert("*".to_owned());
            continue;
        }
        let Some((resource, action)) = scope.split_once(':') else {
            return Err(ErrorCode::InvalidScope.into());
        };
        if action == "*" {
            ensure!(
                ALL_PERMISSIONS.iter().any(|(r, _)| *r == resource),
                ErrorCode::InvalidScope
            );
        } else {
            ensure!(is_valid_permission(scope), ErrorCode::InvalidScope);
        }
        normalized.insert(scope.clone());
    }
    Ok(normalized.into_iter().collect())
}

pub fn grants(permissions: &[String], resource: &str, action: &str) -> bool {
    let exact = format!("{resource}:{action}");
    let wildcard = format!("{resource}:*");
    permissions
        .iter()
        .any(|p| p == "*" || p == "*:*" || p == &wildcard || p == &exact)
}

/// Computes the concrete expanded `<resource>:<action>` intersection across all layers.
pub fn intersect_permissions(layers: &[&[String]]) -> Vec<String> {
    let mut out = Vec::new();
    for (resource, action) in ALL_PERMISSIONS {
        if layers.iter().all(|layer| grants(layer, resource, action)) {
            out.push(format!("{resource}:{action}"));
        }
    }
    out
}

pub fn is_permission_subset(candidate: &[String], allowed: &[String]) -> bool {
    candidate.iter().all(|perm| {
        perm.split_once(':')
            .is_some_and(|(resource, action)| grants(allowed, resource, action))
    })
}

#[derive(Debug, Clone)]
pub struct CustomRole {
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub archived: bool,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RoleCatalog {
    pub custom: BTreeMap<String, CustomRole>,
}

impl RoleCatalog {
    pub async fn load<C: ConnectionTrait>(conn: &C) -> Result<Self> {
        let role_rows = roles::Entity::find()
            .order_by_asc(roles::Column::Id)
            .all(conn)
            .await?;
        let perm_rows = role_permissions::Entity::find()
            .order_by_asc(role_permissions::Column::RoleId)
            .order_by_asc(role_permissions::Column::Permission)
            .all(conn)
            .await?;
        let mut perms_by_role: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in perm_rows {
            perms_by_role
                .entry(row.role_id)
                .or_default()
                .push(row.permission);
        }
        let mut custom = BTreeMap::new();
        for row in role_rows {
            let permissions = perms_by_role.remove(&row.id).unwrap_or_default();
            custom.insert(
                row.id.clone(),
                CustomRole {
                    id: row.id,
                    display_name: row.display_name,
                    enabled: row.enabled,
                    archived: row.archived,
                    permissions,
                },
            );
        }
        Ok(Self { custom })
    }

    /// Any role that may authorize an existing member (includes archived custom roles).
    pub fn known_role(&self, id: &str) -> bool {
        is_builtin_role(id) || self.custom.get(id).is_some_and(|role| role.enabled)
    }

    /// Any role that may be newly assigned to a user (excludes archived roles).
    pub fn assignable_role(&self, id: &str) -> bool {
        is_builtin_role(id)
            || self
                .custom
                .get(id)
                .is_some_and(|role| role.enabled && !role.archived)
    }

    pub fn permissions_for_role(&self, id: &str) -> Vec<String> {
        if let Some(perms) = builtin_permissions(id) {
            return perms;
        }
        self.custom
            .get(id)
            .filter(|role| role.enabled)
            .map_or_else(Vec::new, |role| role.permissions.clone())
    }

    pub fn expanded_permissions_for_role(&self, id: &str) -> Vec<String> {
        let raw = self.permissions_for_role(id);
        intersect_permissions(&[&raw])
    }

    pub fn display_name(&self, id: &str) -> String {
        if let Some(name) = builtin_display_name(id) {
            return name.to_owned();
        }
        self.custom
            .get(id)
            .map_or_else(|| id.to_owned(), |role| role.display_name.clone())
    }
}

struct CachedCatalog {
    loaded_at: Instant,
    catalog: RoleCatalog,
}

#[derive(Default)]
pub struct RoleCache {
    inner: RwLock<Option<CachedCatalog>>,
}

impl RoleCache {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(None),
        }
    }

    pub async fn get<C: ConnectionTrait>(&self, conn: &C) -> Result<RoleCatalog> {
        {
            let guard = self.inner.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.loaded_at.elapsed() < ROLE_CACHE_TTL
            {
                return Ok(cached.catalog.clone());
            }
        }
        let catalog = RoleCatalog::load(conn).await?;
        let mut guard = self.inner.write().await;
        *guard = Some(CachedCatalog {
            loaded_at: Instant::now(),
            catalog: catalog.clone(),
        });
        Ok(catalog)
    }

    pub async fn invalidate(&self) {
        let mut guard = self.inner.write().await;
        *guard = None;
    }
}

/// Checks whether `user` is authorized to perform `action` on `application_id` with payload `d`.
pub fn authorize_action(
    user: &AuthUser,
    action: &str,
    application_id: &str,
    d: &Value,
) -> Result<()> {
    match action {
        // Application-scoped workspace & dashboard read actions
        "overview" => {
            ensure!(user.can_access_app(application_id), ErrorCode::Forbidden);
            let can_read_any = [
                ("dashboard", "read"),
                ("orders", "read"),
                ("deposits", "read"),
                ("payments", "read"),
                ("sweeps", "read"),
                ("rates", "read"),
                ("networks", "read"),
                ("assets", "read"),
                ("webhooks", "read"),
                ("applications", "read"),
                ("users", "read"),
                ("roles", "read"),
                ("audit-events", "read"),
            ]
            .iter()
            .any(|(r, a)| user.can(r, a));
            ensure!(can_read_any, ErrorCode::Forbidden);
        }
        "dashboard" => {
            ensure!(
                user.can_access_app(application_id) && user.can("dashboard", "read"),
                ErrorCode::Forbidden
            );
        }
        "addresses" => {
            ensure!(
                user.can_access_app(application_id) && user.can("deposits", "read"),
                ErrorCode::Forbidden
            );
        }
        "destinations" => {
            ensure!(
                user.can_access_app(application_id)
                    && (user.can("orders", "read")
                        || user.can("deposits", "read")
                        || user.can("sweeps", "read")),
                ErrorCode::Forbidden
            );
        }
        "create" => {
            let resource = if d["kind"].as_str() == Some("deposit") {
                "deposits"
            } else {
                "orders"
            };
            ensure!(
                user.can_access_app(application_id) && user.can(resource, "write"),
                ErrorCode::Forbidden
            );
        }
        "cancel" => {
            let resource = if d["id"].as_str().is_some_and(|id| id.starts_with("dep_")) {
                "deposits"
            } else {
                "orders"
            };
            ensure!(
                user.can_access_app(application_id) && user.can(resource, "write"),
                ErrorCode::Forbidden
            );
        }
        "deposit-address" => {
            ensure!(
                user.can_access_app(application_id) && user.can("deposits", "write"),
                ErrorCode::Forbidden
            );
        }
        "simulate" => {
            ensure!(
                user.can_access_app(application_id)
                    && (user.can("orders", "write") || user.can("deposits", "write")),
                ErrorCode::Forbidden
            );
        }
        "review-preview" | "review-payment" => {
            ensure!(
                user.can_access_app(application_id) && user.can("payments", "review"),
                ErrorCode::Forbidden
            );
        }
        "sweep" => {
            ensure!(
                user.can_access_app(application_id) && user.can("sweeps", "write"),
                ErrorCode::Forbidden
            );
        }
        "gas-wallets" => {
            ensure!(
                user.can("sweeps", "read") || user.can("sweeps", "settings"),
                ErrorCode::Forbidden
            );
        }
        "sweep-settings" => {
            ensure!(user.can("sweeps", "settings"), ErrorCode::Forbidden);
        }
        "webhooks" => {
            ensure!(
                user.can_access_app(application_id) && user.can("webhooks", "read"),
                ErrorCode::Forbidden
            );
        }
        "retry-webhook" => {
            ensure!(
                user.can_access_app(application_id) && user.can("webhooks", "write"),
                ErrorCode::Forbidden
            );
        }
        "applications" => {
            // Creating a new global application requires all-applications scope.
            ensure!(
                user.all_applications && user.can("applications", "write"),
                ErrorCode::Forbidden
            );
        }
        "settings" | "keys" => {
            ensure!(
                user.can_access_app(application_id) && user.can("applications", "write"),
                ErrorCode::Forbidden
            );
        }
        "mode" | "rate" | "remove-rate" => {
            ensure!(user.can("rates", "write"), ErrorCode::Forbidden);
        }
        "add-asset" | "asset" | "remove-asset" | "asset-minimum" => {
            ensure!(user.can("assets", "write"), ErrorCode::Forbidden);
        }
        "rpc-nodes" | "rpc-networks" | "rpc-lookup" => {
            ensure!(user.can("networks", "read"), ErrorCode::Forbidden);
        }
        op if op.starts_with("rpc-") => {
            ensure!(user.can("networks", "write"), ErrorCode::Forbidden);
        }
        // Access & RBAC actions
        "users-list" | "users-roles" | "user-keys-list" => {
            ensure!(user.can("users", "read"), ErrorCode::Forbidden);
        }
        "user-register"
        | "user-register-finish"
        | "user-update"
        | "user-reset-mfa"
        | "user-key-create"
        | "user-key-revoke"
        | "invite" => {
            ensure!(user.can("users", "write"), ErrorCode::Forbidden);
        }
        "roles-list" => {
            ensure!(user.can("roles", "read"), ErrorCode::Forbidden);
        }
        "role-save" | "role-archive" => {
            ensure!(user.can("roles", "write"), ErrorCode::Forbidden);
        }
        "audit-events" => {
            ensure!(user.can("audit-events", "read"), ErrorCode::Forbidden);
        }
        _ => return Err(ErrorCode::Forbidden.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersects_layers_and_validates_custom_permissions() {
        let owner = vec!["*:*".to_owned()];
        let operator = builtin_permissions("operator").expect("operator exists");
        let narrow = vec!["orders:*".to_owned(), "dashboard:read".to_owned()];

        let result = intersect_permissions(&[&owner, &operator, &narrow]);
        assert_eq!(
            result,
            vec!["dashboard:read", "orders:read", "orders:write"]
        );

        assert!(validate_custom_permissions(&["orders:read".into()]).is_ok());
        assert!(validate_custom_permissions(&["roles:write".into()]).is_err());
        assert!(validate_custom_permissions(&["roles:read".into()]).is_err());
        assert!(validate_custom_permissions(&["orders:*".into()]).is_err());

        assert!(validate_role_id("finance_ops").is_ok());
        assert!(validate_role_id("owner").is_err());
        assert!(validate_role_id("operator").is_err());
        assert!(validate_role_id("viewer").is_err());
        assert!(validate_role_id("BadRole").is_err());

        assert!(validate_api_key_scopes(&["*".into()]).is_ok());
        assert!(validate_api_key_scopes(&["orders:*".into(), "dashboard:read".into()]).is_ok());
        assert!(validate_api_key_scopes(&[]).is_err());
        assert!(validate_api_key_scopes(&["nope:read".into()]).is_err());
    }
}
