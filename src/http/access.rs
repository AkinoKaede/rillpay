use crate::{
    App, ErrorCode, client_ip, id,
    identity::{
        self, api_keys, hierarchy,
        rbac::{self, RoleCatalog},
    },
    key,
    storage::entity::{
        admin_api_keys, applications, audit, config, role_permissions, roles, user_applications,
        users,
    },
    types::{AppScope, AuthUser},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Duration, Utc};
use redis::AsyncCommands;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect, Set, TransactionTrait,
    sea_query::{Expr, OnConflict, extension::postgres::PgExpr},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn parse<T: for<'de> Deserialize<'de>>(d: &Value, code: ErrorCode) -> Result<T> {
    serde_json::from_value(d.clone()).map_err(|_| code.into())
}

fn present<'de, T, D>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

async fn ensure_applications_exist<C: ConnectionTrait>(
    conn: &C,
    scope: &AppScope,
) -> Result<Vec<String>> {
    let AppScope::Selected(ids) = scope else {
        return Ok(Vec::new());
    };
    let list: Vec<String> = ids.iter().cloned().collect();
    let count = applications::Entity::find()
        .filter(applications::Column::Id.is_in(list.clone()))
        .count(conn)
        .await?;
    ensure!(count as usize == list.len(), ErrorCode::NotFound);
    Ok(list)
}

async fn resolve_parent<C: ConnectionTrait>(
    conn: &C,
    catalog: &RoleCatalog,
    actor: &AuthUser,
    independent: bool,
    requested_parent: Option<&str>,
    role: &str,
) -> Result<Option<String>> {
    if independent {
        ensure!(actor.is_full_owner(), ErrorCode::Forbidden);
        return Ok(None);
    }
    ensure!(role != "owner", ErrorCode::SubuserOwnerForbidden);
    let parent_name = requested_parent
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&actor.name)
        .to_owned();
    let parent = hierarchy::authorize_user_mutation(conn, catalog, actor, &parent_name).await?;
    let chain = hierarchy::user_chain(conn, &parent.name).await?;
    ensure!(
        (chain.len() as i32) < hierarchy::MAX_USER_DEPTH && chain.iter().all(|u| u.enabled),
        ErrorCode::Forbidden
    );
    Ok(Some(parent.name))
}

fn passkey_count(passkeys: &Value) -> usize {
    passkeys.as_array().map_or(0, Vec::len)
}

fn serialize_user(
    row: &users::Model,
    catalog: &RoleCatalog,
    app_ids: &[String],
    active_keys: usize,
    can_manage: bool,
) -> Value {
    json!({
        "name": row.name,
        "role": row.role,
        "role_display_name": catalog.display_name(&row.role),
        "parent_name": row.parent_name,
        "enabled": row.enabled,
        "password_enabled": row.password_enabled,
        "api_key_enabled": row.api_key_enabled,
        "all_applications": row.all_applications,
        "application_ids": if row.all_applications { Vec::<String>::new() } else { app_ids.to_vec() },
        "totp_enabled": row.totp.is_some(),
        "passkey_count": passkey_count(&row.passkeys),
        "active_key_count": active_keys,
        "created_at": row.created_at,
        "can_manage": can_manage,
    })
}

fn serialize_api_key(row: &admin_api_keys::Model) -> Value {
    json!({
        "id": row.id,
        "user_name": row.user_name,
        "name": row.name,
        "scopes": row.scopes,
        "ip_allowlist": row.ip_allowlist,
        "expires_at": row.expires_at,
        "revoked": row.revoked,
        "last_used_at": row.last_used_at,
        "created_at": row.created_at,
    })
}

pub async fn handle(app: &App, actor: &AuthUser, action: &str, d: &Value) -> Result<Value> {
    match action {
        "users-list" => list_users(app, actor).await,
        "users-roles" => assignable_roles(app, actor).await,
        "user-register" => start_user_register(app, actor, d).await,
        "user-register-finish" => finish_user_register(app, actor, d).await,
        "user-update" => update_user(app, actor, d).await,
        "user-reset-mfa" => reset_user_mfa(app, actor, d).await,
        "invite" => create_invite(app, actor, d).await,
        "user-keys-list" => list_user_keys(app, actor, d).await,
        "user-key-create" => create_user_key(app, actor, d).await,
        "user-key-revoke" => revoke_user_key(app, actor, d).await,
        "roles-list" => list_roles(app, d).await,
        "role-save" => save_role(app, actor, d).await,
        "role-archive" => archive_role(app, actor, d).await,
        "audit-events" => list_audit_events(app, d).await,
        _ => bail!(ErrorCode::NotFound),
    }
}

async fn list_users(app: &App, actor: &AuthUser) -> Result<Value> {
    let catalog = app.roles.get(&app.db).await?;
    let rows = hierarchy::visible_users(&app.db, actor).await?;
    let names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let apps_by_user = hierarchy::load_user_apps(&app.db, &names).await?;

    let mut key_counts: BTreeMap<String, usize> = BTreeMap::new();
    if !names.is_empty() {
        let now = Utc::now();
        let keys = admin_api_keys::Entity::find()
            .filter(admin_api_keys::Column::UserName.is_in(names.clone()))
            .filter(admin_api_keys::Column::Revoked.eq(false))
            .all(&app.db)
            .await?;
        for k in keys {
            if k.expires_at.is_none_or(|exp| exp.to_utc() > now) {
                *key_counts.entry(k.user_name).or_default() += 1;
            }
        }
    }

    let can_write_users = actor.can("users", "write");
    let mut users_json = Vec::with_capacity(rows.len());
    for row in &rows {
        let app_ids: Vec<String> = apps_by_user
            .get(&row.name)
            .map_or_else(Vec::new, |set| set.iter().cloned().collect());
        let active_keys = key_counts.get(&row.name).copied().unwrap_or(0);
        let can_manage = if !can_write_users {
            false
        } else if actor.is_full_owner() {
            true
        } else {
            hierarchy::authorize_user_mutation(&app.db, &catalog, actor, &row.name)
                .await
                .is_ok()
        };
        users_json.push(serialize_user(
            row,
            &catalog,
            &app_ids,
            active_keys,
            can_manage,
        ));
    }

    Ok(json!({ "users": users_json }))
}

async fn assignable_roles(app: &App, actor: &AuthUser) -> Result<Value> {
    let catalog = app.roles.get(&app.db).await?;
    let mut list = Vec::new();
    for id in rbac::BUILTIN_ROLE_IDS {
        if hierarchy::authorize_user_role(&catalog, actor, id).is_ok() {
            list.push(json!({
                "id": id,
                "display_name": catalog.display_name(id),
                "builtin": true,
                "permissions": catalog.expanded_permissions_for_role(id),
            }));
        }
    }
    let mut custom: Vec<_> = catalog
        .custom
        .values()
        .filter(|role| {
            role.enabled
                && !role.archived
                && hierarchy::authorize_user_role(&catalog, actor, &role.id).is_ok()
        })
        .collect();
    custom.sort_by_key(|role| role.display_name.to_lowercase());
    for role in custom {
        list.push(json!({
            "id": role.id,
            "display_name": role.display_name,
            "builtin": false,
            "permissions": catalog.expanded_permissions_for_role(&role.id),
        }));
    }
    Ok(json!({ "roles": list }))
}

#[derive(Deserialize)]
struct UserRegisterStartPayload {
    #[serde(default = "default_register_mode")]
    mode: String,
    name: String,
    message: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    independent: bool,
    #[serde(default)]
    parent_name: Option<String>,
    #[serde(default)]
    all_applications: bool,
    #[serde(default)]
    application_ids: Vec<String>,
}

fn default_register_mode() -> String {
    "create".to_owned()
}

async fn start_user_register(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: UserRegisterStartPayload = parse(d, ErrorCode::InvalidInput)?;
    let name = payload.name.trim().to_owned();
    identity::validate_username(&name)?;
    let catalog = app.roles.get(&app.db).await?;

    let state = match payload.mode.as_str() {
        "create" => {
            ensure!(
                users::Entity::find_by_id(&name)
                    .one(&app.db)
                    .await?
                    .is_none(),
                ErrorCode::Conflict
            );
            let role = payload
                .role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context(ErrorCode::InvalidRole)?
                .to_owned();
            hierarchy::authorize_user_role(&catalog, actor, &role)?;
            let parent_name = resolve_parent(
                &app.db,
                &catalog,
                actor,
                payload.independent,
                payload.parent_name.as_deref(),
                &role,
            )
            .await?;
            let scope = hierarchy::authorize_app_scope(
                actor,
                payload.all_applications,
                &payload.application_ids,
            )?;
            let app_ids = ensure_applications_exist(&app.db, &scope).await?;
            json!({
                "mode": "create",
                "name": name,
                "role": role,
                "independent": payload.independent,
                "parent_name": parent_name,
                "all_applications": scope.is_all(),
                "application_ids": app_ids,
                "permission_ceiling": actor.permissions,
            })
        }
        "reset" => {
            hierarchy::authorize_user_mutation(&app.db, &catalog, actor, &name).await?;
            json!({
                "mode": "reset",
                "name": name,
            })
        }
        _ => bail!(ErrorCode::InvalidInput),
    };

    let options = identity::start_registration(app, &name, &payload.message)?;
    identity::challenge(app, "admin-reg", &actor.name, state, json!(options)).await
}

#[derive(Deserialize)]
struct UserRegisterFinishPayload {
    nonce: String,
    message: String,
}

async fn finish_user_register(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: UserRegisterFinishPayload = parse(d, ErrorCode::InvalidInput)?;
    let state = identity::consume(
        app,
        "admin-reg",
        &actor.name,
        &json!({"nonce": payload.nonce}),
    )
    .await?;
    let record = identity::finish_registration_record(&payload.message)?;
    let mode = state["mode"].as_str().context(ErrorCode::InvalidInput)?;
    let name = state["name"]
        .as_str()
        .context(ErrorCode::InvalidUsername)?
        .to_owned();

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;
    let catalog = RoleCatalog::load(&tx).await?;

    match mode {
        "create" => {
            let role = state["role"]
                .as_str()
                .context(ErrorCode::InvalidRole)?
                .to_owned();
            let independent = state["independent"].as_bool().unwrap_or(false);
            let parent_name = state["parent_name"].as_str().map(str::to_owned);
            let all_applications = state["all_applications"].as_bool().unwrap_or(false);
            let app_ids: Vec<String> =
                state["application_ids"]
                    .as_array()
                    .map_or_else(Vec::new, |items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });

            hierarchy::authorize_user_role(&catalog, actor, &role)?;
            let verified_parent = resolve_parent(
                &tx,
                &catalog,
                actor,
                independent,
                parent_name.as_deref(),
                &role,
            )
            .await?;
            let scope = hierarchy::authorize_app_scope(actor, all_applications, &app_ids)?;
            let verified_apps = ensure_applications_exist(&tx, &scope).await?;
            let ceiling = if state["permission_ceiling"].is_array() {
                state["permission_ceiling"].clone()
            } else {
                json!(actor.permissions)
            };

            let added = users::Entity::insert(users::ActiveModel {
                name: Set(name.clone()),
                uid: Set(uuid::Uuid::new_v4()),
                role: Set(role.clone()),
                record: Set(record),
                credential_id: Set(key()),
                parent_name: Set(verified_parent.clone()),
                permission_ceiling: Set(ceiling),
                all_applications: Set(scope.is_all()),
                enabled: Set(true),
                password_enabled: Set(true),
                api_key_enabled: Set(false),
                ..Default::default()
            })
            .on_conflict(OnConflict::new().do_nothing().to_owned())
            .exec_without_returning(&tx)
            .await?;
            ensure!(added == 1, ErrorCode::Conflict);

            for app_id in &verified_apps {
                user_applications::Entity::insert(user_applications::ActiveModel {
                    user_name: Set(name.clone()),
                    application_id: Set(app_id.clone()),
                })
                .on_conflict(OnConflict::new().do_nothing().to_owned())
                .exec_without_returning(&tx)
                .await?;
            }

            audit::Entity::insert(audit::ActiveModel {
                actor: Set(actor.name.clone()),
                action: Set("user.create".into()),
                detail: Set(json!({
                    "user": name,
                    "role": role,
                    "parent_name": verified_parent,
                    "all_applications": scope.is_all(),
                    "application_ids": verified_apps,
                })),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            tx.commit().await?;
            Ok(json!({ "name": name }))
        }
        "reset" => {
            hierarchy::authorize_user_mutation(&tx, &catalog, actor, &name).await?;
            let updated = users::Entity::update_many()
                .col_expr(users::Column::Record, Expr::val(record))
                .col_expr(users::Column::CredentialId, Expr::val(key()))
                .filter(users::Column::Name.eq(&name))
                .exec(&tx)
                .await?;
            ensure!(updated.rows_affected == 1, ErrorCode::NotFound);
            audit::Entity::insert(audit::ActiveModel {
                actor: Set(actor.name.clone()),
                action: Set("user.password.reset".into()),
                detail: Set(json!({ "user": name })),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            tx.commit().await?;
            Ok(json!({ "name": name }))
        }
        _ => bail!(ErrorCode::InvalidInput),
    }
}

#[derive(Deserialize)]
struct InviteCreatePayload {
    name: String,
    role: String,
    #[serde(default)]
    independent: bool,
    #[serde(default)]
    parent_name: Option<String>,
    #[serde(default)]
    all_applications: bool,
    #[serde(default)]
    application_ids: Vec<String>,
    #[serde(default)]
    application_id: Option<String>,
}

async fn create_invite(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: InviteCreatePayload = parse(d, ErrorCode::InvalidInput)?;
    let name = payload.name.trim().to_owned();
    identity::validate_username(&name)?;
    ensure!(
        users::Entity::find_by_id(&name)
            .one(&app.db)
            .await?
            .is_none(),
        ErrorCode::Conflict
    );

    let role = payload.role.trim().to_owned();
    let catalog = app.roles.get(&app.db).await?;
    hierarchy::authorize_user_role(&catalog, actor, &role)?;

    let parent_name = resolve_parent(
        &app.db,
        &catalog,
        actor,
        payload.independent,
        payload.parent_name.as_deref(),
        &role,
    )
    .await?;

    let mut raw_apps = payload.application_ids;
    if raw_apps.is_empty()
        && !payload.all_applications
        && let Some(single) = payload.application_id
    {
        raw_apps.push(single);
    }
    let scope = hierarchy::authorize_app_scope(actor, payload.all_applications, &raw_apps)?;
    let app_ids = ensure_applications_exist(&app.db, &scope).await?;

    let token = key();
    let invite_record = json!({
        "name": name,
        "role": role,
        "parent_name": parent_name,
        "permission_ceiling": actor.permissions,
        "all_applications": scope.is_all(),
        "application_ids": app_ids,
    });
    let _: () = app
        .auth
        .clone()
        .set_ex(format!("invite:{token}"), invite_record.to_string(), 86400)
        .await?;

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("user.invite".into()),
        detail: Set(json!({
            "user": name,
            "role": role,
            "parent_name": parent_name,
            "all_applications": scope.is_all(),
            "application_ids": app_ids,
        })),
        ..Default::default()
    })
    .exec_without_returning(&app.db)
    .await?;

    Ok(json!({ "url": format!("{}/?invite={token}", app.origin) }))
}

#[derive(Deserialize)]
struct UserUpdatePayload {
    name: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    password_enabled: Option<bool>,
    #[serde(default)]
    api_key_enabled: Option<bool>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    all_applications: Option<bool>,
    #[serde(default)]
    application_ids: Option<Vec<String>>,
}

async fn update_user(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: UserUpdatePayload = parse(d, ErrorCode::InvalidInput)?;
    let name = payload.name.trim().to_owned();
    identity::validate_username(&name)?;

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;
    let catalog = RoleCatalog::load(&tx).await?;
    let target = hierarchy::authorize_user_mutation(&tx, &catalog, actor, &name).await?;

    let mut next_role = target.role.clone();
    if let Some(role) = payload.role.as_deref().map(str::trim)
        && !role.is_empty()
        && role != target.role
    {
        ensure!(target.name != actor.name, ErrorCode::CannotChangeOwnRole);
        ensure!(
            !(target.parent_name.is_some() && role == "owner"),
            ErrorCode::SubuserOwnerForbidden
        );
        hierarchy::authorize_user_role(&catalog, actor, role)?;
        next_role = role.to_owned();
    }

    let next_enabled = payload.enabled.unwrap_or(target.enabled);
    let next_password_enabled = payload.password_enabled.unwrap_or(target.password_enabled);
    let next_api_key_enabled = payload.api_key_enabled.unwrap_or(target.api_key_enabled);

    let updating_scope = payload.all_applications.is_some() || payload.application_ids.is_some();
    let (next_all_apps, next_app_ids) = if updating_scope {
        let want_all = payload.all_applications.unwrap_or(false);
        let raw_ids = payload.application_ids.unwrap_or_default();
        let scope = hierarchy::authorize_app_scope(actor, want_all, &raw_ids)?;
        let verified = ensure_applications_exist(&tx, &scope).await?;
        (scope.is_all(), Some(verified))
    } else {
        (target.all_applications, None)
    };

    if !next_enabled || next_role != "owner" || !next_password_enabled || !next_all_apps {
        let was_root_owner = target.parent_name.is_none() && target.role == "owner";
        if was_root_owner {
            hierarchy::ensure_other_password_owner(&tx, &target.name).await?;
        }
    }

    let mut update = users::Entity::update_many()
        .col_expr(users::Column::Enabled, Expr::val(next_enabled))
        .col_expr(
            users::Column::PasswordEnabled,
            Expr::val(next_password_enabled),
        )
        .col_expr(
            users::Column::ApiKeyEnabled,
            Expr::val(next_api_key_enabled),
        )
        .col_expr(users::Column::Role, Expr::val(next_role.as_str()))
        .col_expr(users::Column::AllApplications, Expr::val(next_all_apps))
        .filter(users::Column::Name.eq(&target.name));

    if !next_password_enabled {
        update = update.col_expr(users::Column::CredentialId, Expr::val(key()));
    }
    update.exec(&tx).await?;

    if let Some(app_ids) = &next_app_ids {
        user_applications::Entity::delete_many()
            .filter(user_applications::Column::UserName.eq(&target.name))
            .exec(&tx)
            .await?;
        if !next_all_apps {
            for app_id in app_ids {
                user_applications::Entity::insert(user_applications::ActiveModel {
                    user_name: Set(target.name.clone()),
                    application_id: Set(app_id.clone()),
                })
                .on_conflict(OnConflict::new().do_nothing().to_owned())
                .exec_without_returning(&tx)
                .await?;
            }
        }
    }

    let affected_names = if !next_enabled {
        hierarchy::subtree_names(&tx, &target.name).await?
    } else {
        vec![target.name.clone()]
    };

    if !next_enabled {
        for member in &affected_names {
            users::Entity::update_many()
                .col_expr(users::Column::CredentialId, Expr::val(key()))
                .filter(users::Column::Name.eq(member))
                .exec(&tx)
                .await?;
        }
    }

    if !next_enabled || !next_api_key_enabled {
        api_keys::revoke_for_users(&tx, &affected_names).await?;
    }

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("user.update".into()),
        detail: Set(json!({
            "user": target.name,
            "role": next_role,
            "enabled": next_enabled,
            "password_enabled": next_password_enabled,
            "api_key_enabled": next_api_key_enabled,
            "all_applications": next_all_apps,
            "application_ids": next_app_ids,
        })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    Ok(json!({ "name": target.name }))
}

#[derive(Deserialize)]
struct NamePayload {
    name: String,
}

async fn reset_user_mfa(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: NamePayload = parse(d, ErrorCode::InvalidInput)?;
    let name = payload.name.trim().to_owned();
    identity::validate_username(&name)?;

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;
    let catalog = RoleCatalog::load(&tx).await?;
    hierarchy::authorize_user_mutation(&tx, &catalog, actor, &name).await?;

    let updated = users::Entity::update_many()
        .col_expr(users::Column::Totp, Expr::val(Option::<String>::None))
        .col_expr(users::Column::LastStep, Expr::val(Option::<i64>::None))
        .col_expr(users::Column::Passkeys, Expr::val(json!([])))
        .col_expr(users::Column::CredentialId, Expr::val(key()))
        .filter(users::Column::Name.eq(&name))
        .exec(&tx)
        .await?;
    ensure!(updated.rows_affected == 1, ErrorCode::NotFound);

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("user.mfa.reset".into()),
        detail: Set(json!({ "user": name })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    Ok(json!({ "reset": true }))
}

async fn list_user_keys(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: NamePayload = parse(d, ErrorCode::InvalidInput)?;
    let name = payload.name.trim().to_owned();
    identity::validate_username(&name)?;
    hierarchy::manageable_user(&app.db, actor, &name).await?;

    let rows = admin_api_keys::Entity::find()
        .filter(admin_api_keys::Column::UserName.eq(&name))
        .order_by_desc(admin_api_keys::Column::CreatedAt)
        .limit(200)
        .all(&app.db)
        .await?;
    let keys: Vec<Value> = rows.iter().map(serialize_api_key).collect();
    Ok(json!({ "keys": keys }))
}

#[derive(Deserialize)]
struct KeyCreatePayload {
    user_name: String,
    #[serde(default)]
    name: String,
    scopes: Vec<String>,
    #[serde(default)]
    never_expires: bool,
    #[serde(default, deserialize_with = "present")]
    expires_at: Option<Option<String>>,
    #[serde(default)]
    ip_allowlist: Option<Value>,
}

async fn create_user_key(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: KeyCreatePayload = parse(d, ErrorCode::InvalidInput)?;
    let user_name = payload.user_name.trim().to_owned();
    identity::validate_username(&user_name)?;

    let key_name = payload.name.trim().to_owned();
    ensure!(key_name.chars().count() <= 64, ErrorCode::InvalidInput);

    let validated_scopes = rbac::validate_api_key_scopes(&payload.scopes)?;

    let expires_at: Option<DateTime<chrono::FixedOffset>> = if payload.never_expires {
        None
    } else {
        let raw = payload
            .expires_at
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .context(ErrorCode::InvalidKeyExpiry)?;
        let parsed =
            DateTime::parse_from_rfc3339(raw.trim()).map_err(|_| ErrorCode::InvalidKeyExpiry)?;
        let now = Utc::now();
        ensure!(
            parsed.to_utc() > now && parsed.to_utc() <= now + Duration::days(3650),
            ErrorCode::InvalidKeyExpiry
        );
        Some(parsed)
    };

    let ip_allowlist = match &payload.ip_allowlist {
        None | Some(Value::Null) => None,
        Some(v) => Some(client_ip::normalize_allowlist(v)?),
    };

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;
    let catalog = RoleCatalog::load(&tx).await?;
    let target = hierarchy::authorize_user_mutation(&tx, &catalog, actor, &user_name).await?;
    ensure!(
        target.enabled && target.api_key_enabled,
        ErrorCode::ApiKeyDisabled
    );

    // Freeze the issuer's authority into the key scopes at issuance time.
    let frozen_scopes = rbac::intersect_permissions(&[&validated_scopes, &actor.permissions]);
    ensure!(!frozen_scopes.is_empty(), ErrorCode::InvalidScope);

    let key_id = id("akey");
    let raw_token = api_keys::generate_raw_token();
    let key_digest = api_keys::digest(&app.admin_key_hmac, &raw_token);

    admin_api_keys::Entity::insert(admin_api_keys::ActiveModel {
        id: Set(key_id.clone()),
        user_name: Set(target.name.clone()),
        name: Set(key_name.clone()),
        digest: Set(key_digest),
        scopes: Set(json!(frozen_scopes)),
        ip_allowlist: Set(ip_allowlist),
        expires_at: Set(expires_at),
        revoked: Set(false),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("user.api-key.create".into()),
        detail: Set(json!({
            "user": target.name,
            "key_id": key_id,
            "name": key_name,
            "scopes": frozen_scopes,
            "expires_at": expires_at,
        })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    Ok(json!({
        "id": key_id,
        "api_key": raw_token,
        "scopes": frozen_scopes,
        "expires_at": expires_at,
    }))
}

#[derive(Deserialize)]
struct KeyRevokePayload {
    id: String,
}

async fn revoke_user_key(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: KeyRevokePayload = parse(d, ErrorCode::InvalidInput)?;
    ensure!(
        crate::shared::valid_id(&payload.id, &["akey"]),
        ErrorCode::NotFound
    );

    let tx = app.db.begin().await?;
    let key_row = admin_api_keys::Entity::find_by_id(&payload.id)
        .one(&tx)
        .await?
        .context(ErrorCode::NotFound)?;
    let catalog = RoleCatalog::load(&tx).await?;
    hierarchy::authorize_user_mutation(&tx, &catalog, actor, &key_row.user_name).await?;

    admin_api_keys::Entity::update_many()
        .col_expr(admin_api_keys::Column::Revoked, Expr::val(true))
        .filter(admin_api_keys::Column::Id.eq(&key_row.id))
        .exec(&tx)
        .await?;

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("user.api-key.revoke".into()),
        detail: Set(json!({
            "user": key_row.user_name,
            "key_id": key_row.id,
        })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    Ok(json!({ "revoked": true }))
}

#[derive(Deserialize)]
struct RolesListPayload {
    #[serde(default)]
    archived: bool,
}

async fn list_roles(app: &App, d: &Value) -> Result<Value> {
    let payload: RolesListPayload = parse(d, ErrorCode::InvalidInput)?;
    let catalog = app.roles.get(&app.db).await?;

    let mut list = Vec::new();
    if !payload.archived {
        for id in rbac::BUILTIN_ROLE_IDS {
            list.push(json!({
                "id": id,
                "display_name": catalog.display_name(id),
                "builtin": true,
                "archived": false,
                "permissions": catalog.expanded_permissions_for_role(id),
            }));
        }
    }

    let mut custom: Vec<_> = catalog
        .custom
        .values()
        .filter(|role| role.archived == payload.archived)
        .collect();
    custom.sort_by_key(|role| role.display_name.to_lowercase());
    for role in custom {
        list.push(json!({
            "id": role.id,
            "display_name": role.display_name,
            "builtin": false,
            "archived": role.archived,
            "permissions": role.permissions,
        }));
    }

    Ok(json!({
        "roles": list,
        "catalog": rbac::assignable_permission_catalog(),
        "all_permissions": rbac::full_permission_catalog(),
    }))
}

#[derive(Deserialize)]
struct RoleSavePayload {
    #[serde(default)]
    id: Option<String>,
    display_name: String,
    permissions: Vec<String>,
}

async fn save_role(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: RoleSavePayload = parse(d, ErrorCode::InvalidInput)?;
    let display_name = rbac::validate_display_name(&payload.display_name)?;
    let permissions = rbac::validate_custom_permissions(&payload.permissions)?;

    let role_id = match payload
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(existing) => {
            if rbac::is_builtin_role(existing) {
                bail!(ErrorCode::BuiltinRoleImmutable);
            }
            rbac::validate_role_id(existing)?;
            existing.to_owned()
        }
        None => id("role").to_lowercase(),
    };

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;

    if let Some(existing) = roles::Entity::find_by_id(&role_id).one(&tx).await? {
        ensure!(!existing.archived, ErrorCode::RoleArchived);
    }

    let now = Utc::now().fixed_offset();
    roles::Entity::insert(roles::ActiveModel {
        id: Set(role_id.clone()),
        display_name: Set(display_name.clone()),
        enabled: Set(true),
        archived: Set(false),
        created_at: Set(now),
        updated_at: Set(now),
    })
    .on_conflict(
        OnConflict::column(roles::Column::Id)
            .update_columns([roles::Column::DisplayName, roles::Column::UpdatedAt])
            .to_owned(),
    )
    .exec_without_returning(&tx)
    .await?;

    role_permissions::Entity::delete_many()
        .filter(role_permissions::Column::RoleId.eq(&role_id))
        .exec(&tx)
        .await?;

    for permission in &permissions {
        role_permissions::Entity::insert(role_permissions::ActiveModel {
            role_id: Set(role_id.clone()),
            permission: Set(permission.clone()),
        })
        .exec_without_returning(&tx)
        .await?;
    }

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set("role.save".into()),
        detail: Set(json!({
            "role": role_id,
            "display_name": display_name,
            "permissions": permissions,
        })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    app.roles.invalidate().await;
    let _ = super::realtime::rbac_changed(app).await;

    Ok(json!({
        "id": role_id,
        "display_name": display_name,
        "permissions": permissions,
    }))
}

#[derive(Deserialize)]
struct RoleArchivePayload {
    id: String,
    archived: bool,
}

async fn archive_role(app: &App, actor: &AuthUser, d: &Value) -> Result<Value> {
    let payload: RoleArchivePayload = parse(d, ErrorCode::InvalidInput)?;
    let role_id = payload.id.trim();
    if rbac::is_builtin_role(role_id) {
        bail!(ErrorCode::BuiltinRoleImmutable);
    }
    rbac::validate_role_id(role_id)?;

    let tx = app.db.begin().await?;
    let _ = config::Entity::find_by_id(true)
        .lock_exclusive()
        .one(&tx)
        .await?;

    let updated = roles::Entity::update_many()
        .col_expr(roles::Column::Archived, Expr::val(payload.archived))
        .col_expr(
            roles::Column::UpdatedAt,
            Expr::val(Utc::now().fixed_offset()),
        )
        .filter(roles::Column::Id.eq(role_id))
        .exec(&tx)
        .await?;
    ensure!(updated.rows_affected == 1, ErrorCode::NotFound);

    audit::Entity::insert(audit::ActiveModel {
        actor: Set(actor.name.clone()),
        action: Set(if payload.archived {
            "role.archive".into()
        } else {
            "role.restore".into()
        }),
        detail: Set(json!({ "role": role_id, "archived": payload.archived })),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;

    tx.commit().await?;
    app.roles.invalidate().await;
    let _ = super::realtime::rbac_changed(app).await;

    Ok(json!({ "id": role_id, "archived": payload.archived }))
}

#[derive(Deserialize)]
struct AuditEventsPayload {
    #[serde(default = "default_page")]
    page: u64,
    #[serde(default = "default_page_size")]
    page_size: u64,
    #[serde(default)]
    actor: String,
    #[serde(default)]
    action: String,
}

const fn default_page() -> u64 {
    1
}

const fn default_page_size() -> u64 {
    25
}

fn contains_pattern(raw: &str) -> String {
    let escaped = raw
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

async fn list_audit_events(app: &App, d: &Value) -> Result<Value> {
    let payload: AuditEventsPayload = parse(d, ErrorCode::InvalidInput)?;
    let page = payload.page.max(1);
    let page_size = payload.page_size.clamp(1, 100);

    let mut condition = Condition::all();
    let actor_filter = payload.actor.trim();
    if !actor_filter.is_empty() {
        condition =
            condition.add(Expr::col(audit::Column::Actor).ilike(contains_pattern(actor_filter)));
    }
    let action_filter = payload.action.trim();
    if !action_filter.is_empty() {
        condition =
            condition.add(Expr::col(audit::Column::Action).ilike(contains_pattern(action_filter)));
    }

    let base = audit::Entity::find().filter(condition);
    let total = base.clone().count(&app.db).await?;
    let pages = total.div_ceil(page_size).max(1);
    let clamped_page = page.min(pages);
    let offset = (clamped_page - 1) * page_size;

    let rows = base
        .order_by_desc(audit::Column::Created)
        .order_by_desc(audit::Column::Id)
        .offset(offset)
        .limit(page_size)
        .all(&app.db)
        .await?;

    let events: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id,
                "actor": row.actor,
                "action": row.action,
                "detail": row.detail,
                "created": row.created,
            })
        })
        .collect();

    Ok(json!({
        "events": events,
        "pagination": {
            "page": clamped_page,
            "page_size": page_size,
            "total": total,
            "pages": pages,
        }
    }))
}
