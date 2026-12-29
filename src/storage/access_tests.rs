use super::entity::{applications, role_permissions, roles, user_applications, users};
use crate::{
    identity::{hierarchy, rbac},
    types::{AppScope, AuthMethod},
};
use anyhow::{Result, ensure};
use sea_orm::{ColumnTrait, ConnectionTrait, Database, EntityTrait, QueryFilter, Set};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use std::collections::BTreeSet;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn rbac_hierarchy_and_migration_round_trip() -> Result<()> {
    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE access_tests")
        .await?;
    url.set_path("/access_tests");
    let db = Database::connect(url.as_str()).await?;
    super::create_schema(&db).await?;

    // Seed two applications.
    applications::Entity::insert(applications::ActiveModel {
        id: Set("default".into()),
        name: Set("Default".into()),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    applications::Entity::insert(applications::ActiveModel {
        id: Set("app_111111111111111111111111".into()),
        name: Set("Secondary".into()),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;

    // Custom role + archived role.
    roles::Entity::insert(roles::ActiveModel {
        id: Set("finance".into()),
        display_name: Set("Finance".into()),
        enabled: Set(true),
        archived: Set(false),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    for perm in ["orders:read", "orders:write", "users:read", "users:write"] {
        role_permissions::Entity::insert(role_permissions::ActiveModel {
            role_id: Set("finance".into()),
            permission: Set(perm.into()),
        })
        .exec_without_returning(&db)
        .await?;
    }
    roles::Entity::insert(roles::ActiveModel {
        id: Set("legacy_ops".into()),
        display_name: Set("Legacy Ops".into()),
        enabled: Set(true),
        archived: Set(true),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    role_permissions::Entity::insert(role_permissions::ActiveModel {
        role_id: Set("legacy_ops".into()),
        permission: Set("dashboard:read".into()),
    })
    .exec_without_returning(&db)
    .await?;

    // Build root -> manager -> subuser hierarchy.
    users::Entity::insert(users::ActiveModel {
        name: Set("root".into()),
        uid: Set(Uuid::new_v4()),
        role: Set("owner".into()),
        record: Set("rec_root".into()),
        credential_id: Set("cred_root".into()),
        parent_name: Set(None),
        permission_ceiling: Set(json!(["*:*"])),
        all_applications: Set(true),
        enabled: Set(true),
        password_enabled: Set(true),
        api_key_enabled: Set(true),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;

    users::Entity::insert(users::ActiveModel {
        name: Set("manager".into()),
        uid: Set(Uuid::new_v4()),
        role: Set("finance".into()),
        record: Set("rec_mgr".into()),
        credential_id: Set("cred_mgr".into()),
        parent_name: Set(Some("root".into())),
        permission_ceiling: Set(json!(["*:*"])),
        all_applications: Set(false),
        enabled: Set(true),
        password_enabled: Set(true),
        api_key_enabled: Set(false),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    user_applications::Entity::insert(user_applications::ActiveModel {
        user_name: Set("manager".into()),
        application_id: Set("default".into()),
    })
    .exec_without_returning(&db)
    .await?;

    users::Entity::insert(users::ActiveModel {
        name: Set("sub".into()),
        uid: Set(Uuid::new_v4()),
        role: Set("operator".into()),
        record: Set("rec_sub".into()),
        credential_id: Set("cred_sub".into()),
        parent_name: Set(Some("manager".into())),
        permission_ceiling: Set(json!(["orders:read", "orders:write", "users:read"])),
        all_applications: Set(false),
        enabled: Set(true),
        password_enabled: Set(true),
        api_key_enabled: Set(false),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    for app_id in ["default", "app_111111111111111111111111"] {
        user_applications::Entity::insert(user_applications::ActiveModel {
            user_name: Set("sub".into()),
            application_id: Set(app_id.into()),
        })
        .exec_without_returning(&db)
        .await?;
    }

    let catalog = rbac::RoleCatalog::load(&db).await?;
    assert!(catalog.known_role("legacy_ops"));
    assert!(!catalog.assignable_role("legacy_ops"));
    assert!(catalog.assignable_role("finance"));

    let (_, sub_auth) =
        hierarchy::resolve_auth_user(&db, &catalog, "sub", vec!["*".into()], AuthMethod::Session)
            .await?;
    assert_eq!(sub_auth.permissions, vec!["orders:read", "orders:write"]);
    assert_eq!(
        sub_auth.app_scope,
        AppScope::Selected(BTreeSet::from(["default".into()]))
    );
    assert!(!sub_auth.can_create_independent_users);

    // Manager can only see self + sub, never root.
    let (_, mgr_auth) = hierarchy::resolve_auth_user(
        &db,
        &catalog,
        "manager",
        vec!["*".into()],
        AuthMethod::Session,
    )
    .await?;
    let visible = hierarchy::visible_users(&db, &mgr_auth).await?;
    let visible_names: BTreeSet<String> = visible.into_iter().map(|u| u.name).collect();
    assert_eq!(
        visible_names,
        BTreeSet::from(["manager".into(), "sub".into()])
    );
    assert!(
        hierarchy::manageable_user(&db, &mgr_auth, "root")
            .await
            .is_err()
    );

    // Last password owner protection.
    assert!(
        hierarchy::ensure_other_password_owner(&db, "root")
            .await
            .is_err()
    );

    // Disabling manager locks out sub immediately.
    users::Entity::update_many()
        .col_expr(users::Column::Enabled, sea_orm::sea_query::Expr::val(false))
        .filter(users::Column::Name.eq("manager"))
        .exec(&db)
        .await?;
    assert!(
        hierarchy::resolve_auth_user(&db, &catalog, "sub", vec!["*".into()], AuthMethod::Session)
            .await
            .is_err()
    );

    // Migration down + up round-trip preserves user application backfill.
    super::migration::Migrator::down(&db, Some(1)).await?;
    super::migration::Migrator::up(&db, None).await?;
    let restored_apps = hierarchy::load_user_apps(&db, &["manager".into()]).await?;
    assert_eq!(
        restored_apps.get("manager"),
        Some(&BTreeSet::from(["default".into()]))
    );
    Ok(())
}
