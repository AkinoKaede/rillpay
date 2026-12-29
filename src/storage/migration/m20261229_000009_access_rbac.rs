use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE user_applications (
                    user_name text NOT NULL REFERENCES users(name) ON DELETE CASCADE,
                    application_id text NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
                    PRIMARY KEY (user_name, application_id)
                 );
                 CREATE INDEX user_applications_application_id_idx
                    ON user_applications (application_id);
                 INSERT INTO user_applications (user_name, application_id)
                    SELECT name, application_id
                    FROM users
                    WHERE application_id IS NOT NULL
                    ON CONFLICT DO NOTHING;
                 ALTER TABLE users
                    ADD COLUMN enabled boolean NOT NULL DEFAULT true,
                    ADD COLUMN password_enabled boolean NOT NULL DEFAULT true,
                    ADD COLUMN api_key_enabled boolean NOT NULL DEFAULT false,
                    ADD COLUMN credential_id text NOT NULL DEFAULT '',
                    ADD COLUMN parent_name text REFERENCES users(name) ON DELETE RESTRICT,
                    ADD COLUMN permission_ceiling jsonb NOT NULL DEFAULT '[\"*:*\"]'::jsonb,
                    ADD COLUMN all_applications boolean NOT NULL DEFAULT false,
                    ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
                 UPDATE users
                    SET all_applications = (application_id IS NULL),
                        credential_id = md5(name || ':' || uid::text || ':' || record);
                 ALTER TABLE users
                    DROP COLUMN application_id;
                 CREATE INDEX users_parent_name_idx
                    ON users (parent_name)
                    WHERE parent_name IS NOT NULL;
                 CREATE TABLE roles (
                    id text PRIMARY KEY,
                    display_name text NOT NULL,
                    enabled boolean NOT NULL DEFAULT true,
                    archived boolean NOT NULL DEFAULT false,
                    created_at timestamptz NOT NULL DEFAULT now(),
                    updated_at timestamptz NOT NULL DEFAULT now()
                 );
                 CREATE TABLE role_permissions (
                    role_id text NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
                    permission text NOT NULL,
                    PRIMARY KEY (role_id, permission)
                 );
                 CREATE TABLE admin_api_keys (
                    id text PRIMARY KEY,
                    user_name text NOT NULL REFERENCES users(name) ON DELETE CASCADE,
                    name text NOT NULL DEFAULT '',
                    digest text NOT NULL UNIQUE,
                    scopes jsonb NOT NULL,
                    ip_allowlist jsonb,
                    expires_at timestamptz,
                    revoked boolean NOT NULL DEFAULT false,
                    last_used_at timestamptz,
                    created_at timestamptz NOT NULL DEFAULT now()
                 );
                 CREATE INDEX admin_api_keys_user_created_idx
                    ON admin_api_keys (user_name, created_at DESC);
                 CREATE INDEX IF NOT EXISTS audit_created_id_idx
                    ON audit (created DESC, id DESC);",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP INDEX IF EXISTS audit_created_id_idx;
                 DROP TABLE IF EXISTS admin_api_keys;
                 DROP TABLE IF EXISTS role_permissions;
                 DROP TABLE IF EXISTS roles;
                 ALTER TABLE users
                    ADD COLUMN application_id text REFERENCES applications(id);
                 UPDATE users u
                    SET application_id = (
                        SELECT ua.application_id
                        FROM user_applications ua
                        WHERE ua.user_name = u.name
                        ORDER BY ua.application_id
                        LIMIT 1
                    )
                    WHERE NOT u.all_applications;
                 DROP INDEX IF EXISTS users_parent_name_idx;
                 ALTER TABLE users
                    DROP COLUMN IF EXISTS created_at,
                    DROP COLUMN IF EXISTS all_applications,
                    DROP COLUMN IF EXISTS permission_ceiling,
                    DROP COLUMN IF EXISTS parent_name,
                    DROP COLUMN IF EXISTS credential_id,
                    DROP COLUMN IF EXISTS api_key_enabled,
                    DROP COLUMN IF EXISTS password_enabled,
                    DROP COLUMN IF EXISTS enabled;
                 DROP TABLE IF EXISTS user_applications;",
            )
            .await?;
        Ok(())
    }
}
