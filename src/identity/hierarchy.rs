use crate::{
    ErrorCode,
    identity::rbac::{self, RoleCatalog},
    storage::entity::{user_applications, users},
    types::{AppScope, AuthMethod, AuthUser},
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const MAX_USER_DEPTH: i32 = 8;

pub fn parse_ceiling(raw: &Value) -> Vec<String> {
    raw.as_array().map_or_else(Vec::new, |items| {
        items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    })
}

/// Loads `name` and all of its ancestors up to `MAX_USER_DEPTH` in a single recursive query.
/// Returned ordered from leaf (`name`) at index 0 up to the root ancestor.
pub async fn user_chain<C: ConnectionTrait>(conn: &C, name: &str) -> Result<Vec<users::Model>> {
    ensure!(!name.is_empty(), ErrorCode::Forbidden);
    let rows = users::Entity::find()
        .from_raw_sql(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT u.* FROM users u
             WHERE u.name IN (
                 WITH RECURSIVE chain AS (
                     SELECT name, parent_name, 0 AS depth
                     FROM users
                     WHERE name = $1
                     UNION ALL
                     SELECT p.name, p.parent_name, c.depth + 1
                     FROM users p
                     JOIN chain c ON p.name = c.parent_name
                     WHERE c.depth < $2 AND c.parent_name IS NOT NULL
                 )
                 SELECT name FROM chain
             )",
            [name.into(), MAX_USER_DEPTH.into()],
        ))
        .all(conn)
        .await?;

    let by_name: HashMap<String, users::Model> =
        rows.into_iter().map(|m| (m.name.clone(), m)).collect();
    let mut chain = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current = Some(name.to_owned());

    while let Some(cur) = current {
        ensure!(
            !seen.contains(&cur) && (chain.len() as i32) < MAX_USER_DEPTH,
            ErrorCode::Forbidden
        );
        seen.insert(cur.clone());
        let entry = by_name.get(&cur).cloned().context(ErrorCode::NotFound)?;
        current = entry.parent_name.clone();
        chain.push(entry);
    }
    ensure!(!chain.is_empty(), ErrorCode::Forbidden);
    Ok(chain)
}

/// Returns the names of `root_name` and all of its descendants up to `MAX_USER_DEPTH`.
pub async fn subtree_names<C: ConnectionTrait>(conn: &C, root_name: &str) -> Result<Vec<String>> {
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "WITH RECURSIVE tree AS (
                 SELECT name, 0 AS depth
                 FROM users
                 WHERE name = $1
                 UNION ALL
                 SELECT u.name, t.depth + 1
                 FROM users u
                 JOIN tree t ON u.parent_name = t.name
                 WHERE t.depth < $2
             )
             SELECT name FROM tree",
            [root_name.into(), MAX_USER_DEPTH.into()],
        ))
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(row.try_get::<String>("", "name")?);
    }
    Ok(out)
}

pub async fn load_user_apps<C: ConnectionTrait>(
    conn: &C,
    names: &[String],
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if names.is_empty() {
        return Ok(map);
    }
    let rows = user_applications::Entity::find()
        .filter(user_applications::Column::UserName.is_in(names.iter().cloned()))
        .order_by_asc(user_applications::Column::ApplicationId)
        .all(conn)
        .await?;
    for row in rows {
        map.entry(row.user_name)
            .or_default()
            .insert(row.application_id);
    }
    Ok(map)
}

/// Pure computation of effective permissions & application scope across a loaded ancestor chain.
pub fn compute_effective(
    chain: &[users::Model],
    apps_by_user: &BTreeMap<String, BTreeSet<String>>,
    catalog: &RoleCatalog,
    principal_scopes: &[String],
) -> (Vec<String>, AppScope, bool) {
    let Some(leaf) = chain.first() else {
        return (Vec::new(), AppScope::Selected(BTreeSet::new()), false);
    };
    if chain.iter().any(|u| !u.enabled) {
        return (Vec::new(), AppScope::Selected(BTreeSet::new()), false);
    }

    let mut owned_layers: Vec<Vec<String>> = Vec::with_capacity(1 + chain.len() * 2);
    owned_layers.push(principal_scopes.to_vec());
    let mut scope = AppScope::All;

    for member in chain {
        owned_layers.push(catalog.permissions_for_role(&member.role));
        owned_layers.push(parse_ceiling(&member.permission_ceiling));
        if !member.all_applications {
            let set = apps_by_user.get(&member.name).cloned().unwrap_or_default();
            scope = scope.intersect(&AppScope::Selected(set));
        }
    }

    let layer_refs: Vec<&[String]> = owned_layers.iter().map(Vec::as_slice).collect();
    let mut permissions = rbac::intersect_permissions(&layer_refs);

    let independent_owner = leaf.role == "owner" && leaf.parent_name.is_none();
    // Only independent owners may change global RBAC role definitions.
    if !independent_owner {
        permissions.retain(|p| p != "roles:write");
    }

    let full_owner = independent_owner
        && rbac::grants(principal_scopes, "roles", "write")
        && rbac::grants(principal_scopes, "users", "write")
        && scope.is_all()
        && rbac::ALL_PERMISSIONS
            .iter()
            .all(|(r, a)| rbac::grants(&permissions, r, a));

    (permissions, scope, full_owner)
}

/// Resolves a full `AuthUser` from PostgreSQL (never cached across requests so revocations apply immediately).
pub async fn resolve_auth_user<C: ConnectionTrait>(
    conn: &C,
    catalog: &RoleCatalog,
    name: &str,
    principal_scopes: Vec<String>,
    auth_method: AuthMethod,
) -> Result<(users::Model, AuthUser)> {
    let chain = user_chain(conn, name)
        .await
        .map_err(|_| anyhow::Error::from(ErrorCode::Unauthorized))?;
    let leaf = chain.first().cloned().context(ErrorCode::Unauthorized)?;
    ensure!(
        chain.iter().all(|u| u.enabled) && catalog.known_role(&leaf.role),
        ErrorCode::Unauthorized
    );

    let names: Vec<String> = chain.iter().map(|u| u.name.clone()).collect();
    let apps_by_user = load_user_apps(conn, &names).await?;
    let (permissions, app_scope, full_owner) =
        compute_effective(&chain, &apps_by_user, catalog, &principal_scopes);

    let auth_user = AuthUser {
        name: leaf.name.clone(),
        role: leaf.role.clone(),
        role_display_name: catalog.display_name(&leaf.role),
        parent_name: leaf.parent_name.clone(),
        all_applications: app_scope.is_all(),
        application_ids: app_scope.ids(),
        permissions,
        can_create_independent_users: full_owner,
        app_scope,
        principal_scopes,
        auth_method,
    };
    Ok((leaf, auth_user))
}

/// Returns users visible to `actor` (all users for `full_owner`, otherwise actor's subtree).
pub async fn visible_users<C: ConnectionTrait>(
    conn: &C,
    actor: &AuthUser,
) -> Result<Vec<users::Model>> {
    if actor.is_full_owner() {
        return Ok(users::Entity::find()
            .order_by_asc(users::Column::CreatedAt)
            .order_by_asc(users::Column::Name)
            .all(conn)
            .await?);
    }
    let names = subtree_names(conn, &actor.name).await?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    Ok(users::Entity::find()
        .filter(users::Column::Name.is_in(names))
        .order_by_asc(users::Column::CreatedAt)
        .order_by_asc(users::Column::Name)
        .all(conn)
        .await?)
}

/// Verifies `target_name` is inside `actor`'s management scope (returning `NOT_FOUND` outside subtree).
pub async fn manageable_user<C: ConnectionTrait>(
    conn: &C,
    actor: &AuthUser,
    target_name: &str,
) -> Result<users::Model> {
    let target = users::Entity::find_by_id(target_name)
        .one(conn)
        .await?
        .context(ErrorCode::NotFound)?;
    if actor.is_full_owner() {
        return Ok(target);
    }
    let names = subtree_names(conn, &actor.name).await?;
    ensure!(names.iter().any(|n| n == target_name), ErrorCode::NotFound);
    Ok(target)
}

/// Verifies `actor` is allowed to assign `role` to a new or existing user.
pub fn authorize_user_role(catalog: &RoleCatalog, actor: &AuthUser, role: &str) -> Result<()> {
    ensure!(catalog.assignable_role(role), ErrorCode::RoleArchived);
    if role == "owner" {
        ensure!(actor.is_full_owner(), ErrorCode::Forbidden);
        return Ok(());
    }
    if actor.is_full_owner() {
        return Ok(());
    }
    let role_perms = catalog.expanded_permissions_for_role(role);
    ensure!(
        rbac::is_permission_subset(&role_perms, &actor.permissions),
        ErrorCode::Forbidden
    );
    Ok(())
}

/// Verifies `actor` can assign the requested application scope without exceeding their own.
pub fn authorize_app_scope(
    actor: &AuthUser,
    all_applications: bool,
    application_ids: &[String],
) -> Result<AppScope> {
    let requested = if all_applications {
        AppScope::All
    } else {
        let mut set = BTreeSet::new();
        for id in application_ids {
            let parsed = crate::types::ApplicationId::parse(id.clone())?;
            set.insert(parsed.as_str().to_owned());
        }
        ensure!(!set.is_empty(), ErrorCode::InvalidInput);
        AppScope::Selected(set)
    };
    ensure!(
        actor.app_scope.contains_scope(&requested),
        ErrorCode::Forbidden
    );
    Ok(requested)
}

/// Verifies `actor` is authorized to mutate `target_name` (within subtree and without privilege escalation).
pub async fn authorize_user_mutation<C: ConnectionTrait>(
    conn: &C,
    catalog: &RoleCatalog,
    actor: &AuthUser,
    target_name: &str,
) -> Result<users::Model> {
    let target = manageable_user(conn, actor, target_name).await?;
    if actor.is_full_owner() {
        return Ok(target);
    }
    // Check target's effective permissions & app scope do not exceed actor's.
    let chain = user_chain(conn, target_name).await?;
    let names: Vec<String> = chain.iter().map(|u| u.name.clone()).collect();
    let apps = load_user_apps(conn, &names).await?;
    let (target_perms, target_scope, _) = compute_effective(&chain, &apps, catalog, &["*".into()]);
    ensure!(
        rbac::is_permission_subset(&target_perms, &actor.permissions)
            && actor.app_scope.contains_scope(&target_scope),
        ErrorCode::Forbidden
    );
    Ok(target)
}

/// Ensures at least one other enabled independent `owner` with `password_enabled = true` exists.
pub async fn ensure_other_password_owner<C: ConnectionTrait>(
    conn: &C,
    excluding_name: &str,
) -> Result<()> {
    let other = users::Entity::find()
        .filter(users::Column::Name.ne(excluding_name))
        .filter(users::Column::ParentName.is_null())
        .filter(users::Column::Role.eq("owner"))
        .filter(users::Column::Enabled.eq(true))
        .filter(users::Column::PasswordEnabled.eq(true))
        .one(conn)
        .await?;
    ensure!(other.is_some(), ErrorCode::LastPasswordOwnerRequired);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;
    use uuid::Uuid;

    fn mock_user(
        name: &str,
        role: &str,
        parent: Option<&str>,
        enabled: bool,
        all_apps: bool,
        ceiling: Value,
    ) -> users::Model {
        users::Model {
            name: name.into(),
            uid: Uuid::new_v4(),
            role: role.into(),
            record: String::new(),
            passkeys: json!([]),
            totp: None,
            last_step: None,
            enabled,
            password_enabled: true,
            api_key_enabled: false,
            credential_id: "cred".into(),
            parent_name: parent.map(str::to_owned),
            permission_ceiling: ceiling,
            all_applications: all_apps,
            created_at: Utc::now().into(),
        }
    }

    #[test]
    fn intersects_permissions_and_app_scope_across_chain() {
        let mut catalog = RoleCatalog::default();
        catalog.custom.insert(
            "mgr".into(),
            rbac::CustomRole {
                id: "mgr".into(),
                display_name: "Manager".into(),
                enabled: true,
                archived: false,
                permissions: vec![
                    "orders:read".into(),
                    "orders:write".into(),
                    "users:read".into(),
                    "users:write".into(),
                ],
            },
        );

        let root = mock_user("root", "owner", None, true, true, json!(["*:*"]));
        let mgr = mock_user("mgr_u", "mgr", Some("root"), true, false, json!(["*:*"]));
        let sub = mock_user(
            "sub_u",
            "operator",
            Some("mgr_u"),
            true,
            false,
            json!(["orders:read", "orders:write", "users:read"]),
        );

        let mut apps = BTreeMap::new();
        apps.insert(
            "mgr_u".into(),
            BTreeSet::from(["default".into(), "app_1".into()]),
        );
        apps.insert(
            "sub_u".into(),
            BTreeSet::from(["app_1".into(), "app_2".into()]),
        );

        let chain = vec![sub.clone(), mgr.clone(), root.clone()];
        let (perms, scope, full_owner) = compute_effective(&chain, &apps, &catalog, &["*".into()]);
        assert_eq!(perms, vec!["orders:read", "orders:write"]);
        assert_eq!(scope, AppScope::Selected(BTreeSet::from(["app_1".into()])));
        assert!(!full_owner);

        // Disabling an ancestor immediately zeros out permissions.
        let mut disabled_mgr = mgr;
        disabled_mgr.enabled = false;
        let (perms, _, _) =
            compute_effective(&[sub, disabled_mgr, root], &apps, &catalog, &["*".into()]);
        assert!(perms.is_empty());
    }

    #[test]
    fn root_owner_guardrail_strips_roles_write_from_subusers() {
        let catalog = RoleCatalog::default();
        let root = mock_user("root", "owner", None, true, true, json!(["*:*"]));
        let sub_owner = mock_user("sub", "owner", Some("root"), true, true, json!(["*:*"]));
        let apps = BTreeMap::new();

        let (root_perms, _, root_full) =
            compute_effective(std::slice::from_ref(&root), &apps, &catalog, &["*".into()]);
        assert!(rbac::grants(&root_perms, "roles", "write"));
        assert!(root_full);

        let (sub_perms, _, sub_full) =
            compute_effective(&[sub_owner, root], &apps, &catalog, &["*".into()]);
        assert!(!rbac::grants(&sub_perms, "roles", "write"));
        assert!(!sub_full);
    }
}
