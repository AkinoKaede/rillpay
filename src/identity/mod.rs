pub mod api_keys;
pub mod hierarchy;
mod passkeys;
pub mod rbac;
pub mod turnstile;

use crate::{
    App, ErrorCode, field, key, response,
    storage::entity::{admin_api_keys, audit, config, user_applications, users},
    types::{AuthMethod, AuthUser},
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    http::{HeaderMap, HeaderValue},
    response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use opaque_ke::{
    CredentialFinalization, CredentialRequest, Identifiers, RegistrationRequest, ServerLogin,
    ServerLoginParameters, ServerRegistration, ServerSetup,
};
use rand::rngs::OsRng;
use redis::AsyncCommands;
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect, SelectExt, Set,
    TransactionTrait,
    sea_query::{Expr, OnConflict},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use totp_rs::{Builder, Secret, Totp};
use uuid::Uuid;
use webauthn_rs::prelude::{
    CreationChallengeResponse, DiscoverableAuthentication, PublicKeyCredential,
};

pub(crate) fn validate_username(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "@._-".contains(c)),
        ErrorCode::InvalidUsername
    );
    Ok(())
}

async fn store_keys(
    app: &App,
    name: &str,
    original: &Value,
    keys: Vec<passkeys::Stored>,
) -> Result<()> {
    let updated = users::Entity::update_many()
        .col_expr(users::Column::Passkeys, Expr::val(json!(keys)))
        .filter(users::Column::Name.eq(name))
        .filter(users::Column::Passkeys.eq(original.clone()))
        .exec(&app.db)
        .await?;
    ensure!(updated.rows_affected == 1, "CONFLICT");
    Ok(())
}

pub struct Suite;
impl opaque_ke::CipherSuite for Suite {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2_opaque::Sha512>;
    type Ksf = argon2::Argon2<'static>;
}

pub fn setup(path: &std::path::Path) -> Result<ServerSetup<Suite>> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if path.exists() {
        return Ok(ServerSetup::deserialize(&std::fs::read(path)?)?);
    }
    // Concurrent API and worker starts must all read the same complete setup.
    let setup = ServerSetup::<Suite>::new(&mut OsRng);
    let staging = path.with_extension(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staging)?;
    let installed = file
        .write_all(&setup.serialize())
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::hard_link(&staging, path));
    std::fs::remove_file(staging)?;
    match installed {
        Ok(()) => Ok(setup),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(ServerSetup::deserialize(&std::fs::read(path)?)?)
        }
        Err(err) => Err(err.into()),
    }
}

/// Ties sessions and unfinished sign-ins to one password. Every registration
/// produces a new record, so changing the password ends all of them.
fn fingerprint(record: &str) -> String {
    B64.encode(Sha256::digest(record))
}

pub(crate) fn start_registration(app: &App, name: &str, message_b64: &str) -> Result<String> {
    let raw = B64.decode(message_b64).context(ErrorCode::InvalidInput)?;
    let answer = ServerRegistration::<Suite>::start(
        &app.opaque,
        RegistrationRequest::deserialize(&raw).map_err(|_| ErrorCode::InvalidInput)?,
        name.as_bytes(),
    )?;
    Ok(B64.encode(answer.message.serialize()))
}

pub(crate) fn finish_registration_record(message_b64: &str) -> Result<String> {
    let raw = B64.decode(message_b64).context(ErrorCode::InvalidInput)?;
    let record =
        ServerRegistration::<Suite>::deserialize(&raw).map_err(|_| ErrorCode::InvalidInput)?;
    Ok(B64.encode(record.serialize()))
}

/// Returns the state to keep and the message for the client.
fn start_login(
    app: &App,
    name: &str,
    record: Option<&str>,
    request: &[u8],
) -> Result<(Value, String)> {
    let registration = record
        .map(|s| -> Result<_> { Ok(ServerRegistration::deserialize(&B64.decode(s)?)?) })
        .transpose()?;
    let start = ServerLogin::<Suite>::start(
        &mut OsRng,
        &app.opaque,
        registration,
        CredentialRequest::deserialize(request)?,
        name.as_bytes(),
        ServerLoginParameters::default(),
    )?;
    Ok((
        json!({"login":B64.encode(start.state.serialize()),"record":record.map(fingerprint)}),
        B64.encode(start.message.serialize()),
    ))
}

fn finish_login(saved: &Value, record: Option<&str>, proof: &[u8]) -> Result<()> {
    let login = ServerLogin::<Suite>::deserialize(&B64.decode(field(saved, "login")?)?)?;
    login
        .finish(
            CredentialFinalization::deserialize(proof)?,
            ServerLoginParameters {
                identifiers: Identifiers::default(),
                context: None,
            },
        )
        .map_err(|_| anyhow::anyhow!("LOGIN_FAILED"))?;
    // The password may have changed since this sign-in started.
    ensure!(
        saved["record"] == json!(record.map(fingerprint)),
        "LOGIN_FAILED"
    );
    Ok(())
}

fn session(headers: &HeaderMap) -> Result<String> {
    let token = headers
        .get("cookie")
        .and_then(|h| h.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .find_map(|c| c.trim().strip_prefix("rill="))
        })
        .context(ErrorCode::Unauthorized)?;
    Ok(format!("session:{token}"))
}

pub async fn authenticate(app: &App, headers: &HeaderMap, ip: Option<IpAddr>) -> Result<AuthUser> {
    if let Some(raw) = api_keys::bearer_token(headers) {
        return api_keys::authenticate(app, raw, ip).await;
    }
    let saved: Option<String> = app.auth.clone().get(session(headers)?).await?;
    let saved: Value = serde_json::from_str(&saved.context(ErrorCode::Unauthorized)?)
        .ok()
        .context(ErrorCode::Unauthorized)?;
    let name = saved["name"].as_str().context(ErrorCode::Unauthorized)?;
    let catalog = app.roles.get(&app.db).await?;
    let (leaf, auth_user) = hierarchy::resolve_auth_user(
        &app.db,
        &catalog,
        name,
        vec!["*".to_owned()],
        AuthMethod::Session,
    )
    .await?;
    ensure!(
        leaf.enabled
            && leaf.password_enabled
            && saved["record"] == fingerprint(&leaf.record)
            && saved["credential_id"].as_str() == Some(leaf.credential_id.as_str()),
        ErrorCode::Unauthorized
    );
    Ok(auth_user)
}

pub async fn user(app: &App, headers: &HeaderMap) -> Result<AuthUser> {
    authenticate(app, headers, None).await
}

pub fn respond(mut result: Result<Value>) -> Response {
    let token = result
        .as_mut()
        .ok()
        .and_then(|v| v.as_object_mut()?.remove("_cookie"));
    let mut res = response(result);
    if let Some(token) = token.as_ref().and_then(Value::as_str) {
        let duration = if token.is_empty() { 0 } else { 43200 };
        let cookie = format!("rill={token}; HttpOnly; Path=/; SameSite=Strict; Max-Age={duration}");
        res.headers_mut().insert(
            "set-cookie",
            HeaderValue::from_str(&cookie).expect("session tokens are plain text"),
        );
    }
    res.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    res
}

pub(crate) async fn challenge(
    app: &App,
    purpose: &str,
    name: &str,
    state: Value,
    options: Value,
) -> Result<Value> {
    let nonce = key();
    // Scanning a code into an authenticator app takes longer than answering a prompt.
    let seconds = if purpose == "totp" { 600 } else { 120 };
    let _: () = app
        .auth
        .clone()
        .set_ex(
            format!("{purpose}:{name}:{nonce}"),
            state.to_string(),
            seconds,
        )
        .await?;
    Ok(json!({"nonce":nonce,"options":options}))
}

pub(crate) async fn consume(app: &App, purpose: &str, name: &str, data: &Value) -> Result<Value> {
    let nonce = field(data, "nonce")?;
    let saved: Option<String> = app
        .auth
        .clone()
        .get_del(format!("{purpose}:{name}:{nonce}"))
        .await?;
    Ok(serde_json::from_str(&saved.context("LOGIN_FAILED")?)?)
}

fn registration_options(options: &CreationChallengeResponse) -> Value {
    let mut public_key = json!(options.public_key);
    if let Some(selection) = public_key["authenticatorSelection"].as_object_mut() {
        selection.insert("residentKey".into(), json!("preferred"));
        selection.insert("requireResidentKey".into(), json!(false));
    }
    public_key
}

async fn ensure_password_login_active(app: &App, name: &str) -> Result<users::Model> {
    let chain = hierarchy::user_chain(&app.db, name)
        .await
        .map_err(|_| anyhow::anyhow!("LOGIN_FAILED"))?;
    let leaf = chain.first().cloned().context("LOGIN_FAILED")?;
    ensure!(
        leaf.password_enabled && chain.iter().all(|u| u.enabled),
        "LOGIN_FAILED"
    );
    Ok(leaf)
}

async fn issue_session(
    app: &App,
    name: &str,
    record: Option<&str>,
    credential_id: &str,
) -> Result<Value> {
    let token = key();
    let _: () = app
        .auth
        .clone()
        .set_ex(
            format!("session:{token}"),
            json!({
                "name": name,
                "record": record.map(fingerprint),
                "credential_id": credential_id,
            })
            .to_string(),
            43200,
        )
        .await?;
    Ok(json!({"_cookie":token}))
}

pub async fn handle(
    app: &App,
    headers: &HeaderMap,
    op: &str,
    data: &Value,
    ip: IpAddr,
) -> Result<Value> {
    if op == "auth-status" {
        let initial = !users::Entity::find().exists(&app.db).await?;
        return Ok(json!({
            "initial": initial,
            "live": app.networks.live,
            "testing": std::env::var_os("RILLPAY_TEST_INSTANCE").is_some(),
            "captcha": app.captcha.as_ref().map(|v| &v.site_key),
            "user": authenticate(app, headers, Some(ip)).await.ok(),
        }));
    }
    if op == "auth-logout" {
        if let Ok(key) = session(headers) {
            let _: usize = app.auth.clone().del(key).await?;
        }
        return Ok(json!({"_cookie":""}));
    }
    if op == "auth-revoke-key" {
        let auth_user = authenticate(app, headers, Some(ip)).await?;
        let key_id = auth_user
            .api_key_id()
            .context(ErrorCode::Forbidden)?
            .to_owned();
        let tx = app.db.begin().await?;
        let updated = admin_api_keys::Entity::update_many()
            .col_expr(admin_api_keys::Column::Revoked, Expr::val(true))
            .filter(admin_api_keys::Column::Id.eq(&key_id))
            .filter(admin_api_keys::Column::Revoked.eq(false))
            .exec(&tx)
            .await?;
        ensure!(updated.rows_affected == 1, ErrorCode::NotFound);
        audit::Entity::insert(audit::ActiveModel {
            actor: Set(auth_user.name),
            action: Set("user.api-key.self-revoke".into()),
            detail: Set(json!({"key_id": key_id})),
            ..Default::default()
        })
        .exec_without_returning(&tx)
        .await?;
        tx.commit().await?;
        return Ok(json!({"revoked": true}));
    }

    let empty_name = matches!(&data["name"], Value::Null)
        || data["name"].as_str().is_some_and(|s| s.trim().is_empty());
    if matches!(op, "auth-passkey" | "auth-passkey-finish") && empty_name {
        crate::limits::minute(app, &format!("auth:passkey:{ip}"), 40).await?;
        if op == "auth-passkey" {
            if let Some(captcha) = &app.captcha {
                captcha.verify(&app.http, data, ip).await?;
            }
            let (options, state) = app.webauthn.start_discoverable_authentication()?;
            return challenge(app, "passkey", "", json!(state), json!(options.public_key)).await;
        }
        let state: DiscoverableAuthentication =
            serde_json::from_value(consume(app, "passkey", "", data).await?)?;
        let credential: PublicKeyCredential = serde_json::from_value(data["credential"].clone())
            .map_err(|_| anyhow::anyhow!("LOGIN_FAILED"))?;
        let (uid, cred_id) = app
            .webauthn
            .identify_discoverable_authentication(&credential)
            .map_err(|_| anyhow::anyhow!("LOGIN_FAILED"))?;
        let entry = users::Entity::find()
            .filter(users::Column::Uid.eq(uid))
            .one(&app.db)
            .await?
            .context("LOGIN_FAILED")?;
        let leaf = ensure_password_login_active(app, &entry.name).await?;
        let account = json!(leaf);
        let mut keys = passkeys::load(&account)?;
        let index = keys
            .iter()
            .position(|k| k.key.cred_id().as_slice() == cred_id)
            .context("LOGIN_FAILED")?;
        let result = app
            .webauthn
            .finish_discoverable_authentication_v2(&credential, state, &keys[index].key)
            .map_err(|_| anyhow::anyhow!("LOGIN_FAILED"))?;
        if keys[index].key.update_credential(&result).is_some() {
            keys[index].used = Some(chrono::Utc::now());
        }
        store_keys(app, &leaf.name, &account["passkeys"], keys).await?;
        return issue_session(
            app,
            &leaf.name,
            Some(leaf.record.as_str()),
            &leaf.credential_id,
        )
        .await;
    }

    let name = field(data, "name")?;
    validate_username(name)?;
    crate::limits::minute(app, &format!("auth:{name}"), 40).await?;
    if let Some(captcha) = &app.captcha
        && matches!(op, "auth-register" | "auth-login" | "auth-passkey")
    {
        if op == "auth-login" && data["grant"].is_string() {
            consume(
                app,
                "after-registration",
                name,
                &json!({"nonce":data["grant"]}),
            )
            .await?;
        } else {
            captcha.verify(&app.http, data, ip).await?;
        }
    }
    let user_row = users::Entity::find_by_id(name).one(&app.db).await?;
    let account = json!(user_row);
    if op.starts_with("auth-add")
        || op.starts_with("auth-totp")
        || matches!(
            op,
            "auth-security" | "auth-remove-passkey" | "auth-password" | "auth-password-finish"
        )
    {
        ensure!(
            authenticate(app, headers, Some(ip)).await?.name == name,
            ErrorCode::Forbidden
        );
    }
    let mut record = account["record"].as_str().map(str::to_owned);
    let credential_id: String;
    let decode =
        |part: &str| -> Result<Vec<u8>> { B64.decode(field(data, part)?).context("LOGIN_FAILED") };
    match op {
        "auth-register" | "auth-register-finish" => {
            let initial = !users::Entity::find().exists(&app.db).await?;
            let invite = data["invite"].as_str().unwrap_or("");
            let invite_info: Value = if initial {
                json!({
                    "name": name,
                    "role": "owner",
                    "parent_name": null,
                    "permission_ceiling": ["*:*"],
                    "all_applications": true,
                    "application_ids": [],
                    "bootstrap": true,
                })
            } else {
                let saved: Option<String> =
                    app.auth.clone().get(format!("invite:{invite}")).await?;
                let info: Value = serde_json::from_str(&saved.context("FORBIDDEN")?)?;
                ensure!(info["name"] == name, "FORBIDDEN");
                info
            };
            let role = field(&invite_info, "role")?.to_owned();
            if op == "auth-register" {
                let answer = ServerRegistration::start(
                    &app.opaque,
                    RegistrationRequest::deserialize(&decode("message")?)?,
                    name.as_bytes(),
                )?;
                return challenge(
                    app,
                    "register",
                    name,
                    json!(role),
                    json!(B64.encode(answer.message.serialize())),
                )
                .await;
            }
            ensure!(
                consume(app, "register", name, data).await? == role,
                "FORBIDDEN"
            );
            let reg_record = ServerRegistration::<Suite>::deserialize(&decode("message")?)?;
            let is_bootstrap = invite_info["bootstrap"].as_bool().unwrap_or(false);
            let parent_name = invite_info["parent_name"].as_str().map(str::to_owned);
            let ceiling = if invite_info["permission_ceiling"].is_array() {
                invite_info["permission_ceiling"].clone()
            } else {
                json!(["*:*"])
            };
            let all_applications = invite_info["all_applications"]
                .as_bool()
                .unwrap_or(is_bootstrap);
            let mut app_ids: Vec<String> =
                invite_info["application_ids"]
                    .as_array()
                    .map_or_else(Vec::new, |items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });
            if app_ids.is_empty()
                && let Some(legacy_app) = invite_info["application_id"].as_str()
            {
                app_ids.push(legacy_app.to_owned());
            }

            let tx = app.db.begin().await?;
            let _ = config::Entity::find_by_id(true)
                .lock_exclusive()
                .one(&tx)
                .await?;
            if is_bootstrap {
                ensure!(!users::Entity::find().exists(&tx).await?, "CONFLICT");
            } else {
                let catalog = rbac::RoleCatalog::load(&tx).await?;
                ensure!(catalog.assignable_role(&role), ErrorCode::RoleArchived);
                if let Some(parent) = parent_name.as_deref() {
                    let chain = hierarchy::user_chain(&tx, parent).await?;
                    ensure!(chain.iter().all(|u| u.enabled), ErrorCode::Forbidden);
                }
            }
            let new_cred = key();
            let added = users::Entity::insert(users::ActiveModel {
                name: Set(name.into()),
                uid: Set(Uuid::new_v4()),
                role: Set(role.clone()),
                record: Set(B64.encode(reg_record.serialize())),
                credential_id: Set(new_cred),
                parent_name: Set(parent_name.clone()),
                permission_ceiling: Set(ceiling),
                all_applications: Set(all_applications),
                api_key_enabled: Set(false),
                ..Default::default()
            })
            .on_conflict(OnConflict::new().do_nothing().to_owned())
            .exec_without_returning(&tx)
            .await?;
            ensure!(added == 1, "CONFLICT");
            if !all_applications {
                for app_id in &app_ids {
                    user_applications::Entity::insert(user_applications::ActiveModel {
                        user_name: Set(name.into()),
                        application_id: Set(app_id.clone()),
                    })
                    .on_conflict(OnConflict::new().do_nothing().to_owned())
                    .exec_without_returning(&tx)
                    .await?;
                }
            }
            audit::Entity::insert(audit::ActiveModel {
                actor: Set(name.into()),
                action: Set(if is_bootstrap {
                    "user.bootstrap".into()
                } else {
                    "user.register".into()
                }),
                detail: Set(json!({
                    "user": name,
                    "role": role,
                    "parent_name": parent_name,
                    "all_applications": all_applications,
                    "application_ids": app_ids,
                })),
                ..Default::default()
            })
            .exec_without_returning(&tx)
            .await?;
            tx.commit().await?;

            if !is_bootstrap && !invite.is_empty() {
                let _: usize = app.auth.clone().del(format!("invite:{invite}")).await?;
            }
            if app.captcha.is_some() {
                return challenge(app, "after-registration", name, json!(true), Value::Null).await;
            }
            return Ok(json!({}));
        }
        "auth-login" => {
            let (state, answer) = start_login(app, name, record.as_deref(), &decode("message")?)?;
            return challenge(app, "login", name, state, json!(answer)).await;
        }
        "auth-login-finish" => {
            let saved = consume(app, "login", name, data).await?;
            finish_login(&saved, record.as_deref(), &decode("message")?)?;
            let leaf = ensure_password_login_active(app, name).await?;
            credential_id = leaf.credential_id;
            if let Some(uri) = account["totp"].as_str() {
                let step = Totp::from_url(uri)?
                    .check_current(data["code"].as_str().unwrap_or(""))
                    .context("TOTP_REQUIRED")?;
                let advanced = users::Entity::update_many()
                    .col_expr(users::Column::LastStep, Expr::val(step as i64))
                    .filter(users::Column::Name.eq(name))
                    .filter(
                        Condition::any()
                            .add(users::Column::LastStep.is_null())
                            .add(users::Column::LastStep.lt(step as i64)),
                    )
                    .exec(&app.db)
                    .await?;
                ensure!(advanced.rows_affected == 1, "LOGIN_FAILED");
            }
        }
        "auth-password" => {
            // The answer already lets the client test a guess at the current password.
            crate::limits::minute(app, &format!("password:{name}"), 5).await?;
            let (state, login) = start_login(app, name, record.as_deref(), &decode("message")?)?;
            let registration = ServerRegistration::<Suite>::start(
                &app.opaque,
                RegistrationRequest::deserialize(&decode("registration")?)?,
                name.as_bytes(),
            )?;
            return challenge(
                app,
                "password",
                name,
                state,
                json!({"login":login,"registration":B64.encode(registration.message.serialize())}),
            )
            .await;
        }
        "auth-password-finish" => {
            let saved = consume(app, "password", name, data).await?;
            finish_login(&saved, record.as_deref(), &decode("message")?)
                .context("INCORRECT_PASSWORD")?;
            let replacement = B64
                .encode(ServerRegistration::<Suite>::deserialize(&decode("record")?)?.serialize());
            let next_cred = key();
            let mut update = users::Entity::update_many()
                .col_expr(users::Column::Record, Expr::val(replacement.as_str()))
                .col_expr(users::Column::CredentialId, Expr::val(next_cred.as_str()))
                .filter(users::Column::Name.eq(name))
                .filter(users::Column::Record.eq(record.as_deref()));
            let mut refused = "CONFLICT";
            if let Some(uri) = account["totp"].as_str() {
                refused = "INVALID_CODE";
                let step = Totp::from_url(uri)?
                    .check_current(data["code"].as_str().unwrap_or(""))
                    .context(refused)?;
                update = update
                    .col_expr(users::Column::LastStep, Expr::val(step as i64))
                    .filter(users::Column::Totp.eq(uri))
                    .filter(users::Column::LastStep.lt(step as i64));
            } else {
                update = update.filter(users::Column::Totp.is_null());
            }
            ensure!(update.exec(&app.db).await?.rows_affected == 1, refused);
            record = Some(replacement);
            credential_id = next_cred;
        }
        "auth-totp" => {
            ensure!(account["totp"].is_null(), "CONFLICT");
            let uri = Builder::new()
                .with_secret(Secret::generate())
                .with_issuer(Some("RillPay"))
                .with_account_name(name)
                .build()?
                .to_url()?;
            return challenge(app, "totp", name, json!(uri), json!(uri)).await;
        }
        "auth-totp-finish" => {
            // A mistyped code must not discard the secret the user just scanned.
            let setup = format!("totp:{name}:{}", field(data, "nonce")?);
            let saved: Option<String> = app.auth.clone().get(&setup).await?;
            let saved: Value = serde_json::from_str(&saved.context("SETUP_EXPIRED")?)?;
            let uri = saved.as_str().context("SETUP_EXPIRED")?;
            let step = Totp::from_url(uri)?
                .check_current(field(data, "code")?)
                .context("INVALID_CODE")?;
            let updated = users::Entity::update_many()
                .col_expr(users::Column::Totp, Expr::val(uri))
                .col_expr(users::Column::LastStep, Expr::val(step as i64))
                .filter(users::Column::Name.eq(name))
                .filter(users::Column::Totp.is_null())
                .exec(&app.db)
                .await?;
            ensure!(updated.rows_affected == 1, "CONFLICT");
            let _: usize = app.auth.clone().del(setup).await?;
            return Ok(json!({}));
        }
        "auth-totp-disable" => {
            crate::limits::minute(app, &format!("totp-disable:{name}"), 5).await?;
            let uri = account["totp"].as_str().context("CONFLICT")?;
            let step = Totp::from_url(uri)?
                .check_current(field(data, "code")?)
                .context("INVALID_CODE")?;
            let updated = users::Entity::update_many()
                .col_expr(users::Column::Totp, Expr::val(Option::<String>::None))
                .filter(users::Column::Name.eq(name))
                .filter(users::Column::Totp.eq(uri))
                .filter(users::Column::LastStep.lt(step as i64))
                .exec(&app.db)
                .await?;
            ensure!(updated.rows_affected == 1, "INVALID_CODE");
            return Ok(json!({}));
        }
        "auth-security" => {
            let keys = passkeys::load(&account)?;
            return Ok(json!({
                "totp": account["totp"].is_string(),
                "passkeys": keys.iter().map(passkeys::describe).collect::<Vec<_>>(),
                "limit": passkeys::LIMIT,
            }));
        }
        "auth-remove-passkey" => {
            let mut keys = passkeys::load(&account)?;
            let before = keys.len();
            keys.retain(|k| json!(k.key.cred_id()) != data["id"]);
            ensure!(keys.len() < before, "NOT_FOUND");
            store_keys(app, name, &account["passkeys"], keys).await?;
            return Ok(json!({}));
        }
        "auth-add" | "auth-passkey" => {
            let stored = passkeys::load(&account)?;
            if op == "auth-add" {
                let label = passkeys::label(field(data, "label")?)?;
                ensure!(stored.len() < passkeys::LIMIT, "PASSKEY_LIMIT");
                let (options, state) = app.webauthn.start_passkey_registration(
                    field(&account, "uid")?.parse()?,
                    name,
                    name,
                    Some(stored.iter().map(|k| k.key.cred_id().clone()).collect()),
                )?;
                return challenge(
                    app,
                    "add",
                    name,
                    json!({"label":label,"state":state}),
                    registration_options(&options),
                )
                .await;
            }
            ensure!(!stored.is_empty(), "LOGIN_FAILED");
            let keys: Vec<_> = stored.into_iter().map(|k| k.key).collect();
            let (options, state) = app.webauthn.start_passkey_authentication(&keys)?;
            return challenge(
                app,
                "passkey",
                name,
                json!(state),
                json!(options.public_key),
            )
            .await;
        }
        "auth-add-finish" => {
            let mut saved = consume(app, "add", name, data).await?;
            let credential = app.webauthn.finish_passkey_registration(
                &serde_json::from_value(data["credential"].clone())?,
                &serde_json::from_value(saved["state"].take())?,
            )?;
            let mut keys = passkeys::load(&account)?;
            ensure!(keys.len() < passkeys::LIMIT, "PASSKEY_LIMIT");
            keys.push(passkeys::Stored {
                name: Some(field(&saved, "label")?.into()),
                created: Some(chrono::Utc::now()),
                used: None,
                key: credential,
            });
            store_keys(app, name, &account["passkeys"], keys).await?;
            return Ok(json!({}));
        }
        "auth-passkey-finish" => {
            let state = consume(app, "passkey", name, data).await?;
            let leaf = ensure_password_login_active(app, name).await?;
            credential_id = leaf.credential_id;
            let result = app.webauthn.finish_passkey_authentication(
                &serde_json::from_value(data["credential"].clone())?,
                &serde_json::from_value(state)?,
            )?;
            let mut keys = passkeys::load(&account)?;
            for k in &mut keys {
                // None means the assertion came from another passkey.
                if k.key.update_credential(&result).is_some() {
                    k.used = Some(chrono::Utc::now());
                }
            }
            store_keys(app, name, &account["passkeys"], keys).await?;
        }
        _ => bail!("NOT_FOUND"),
    }
    issue_session(app, name, record.as_deref(), &credential_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use webauthn_rs::prelude::{Url, WebauthnBuilder};

    #[test]
    fn passkey_registration_prefers_resident_keys_and_discoverable_auth_serializes() -> Result<()> {
        let origin = Url::parse("https://pay.example.com")?;
        let webauthn = WebauthnBuilder::new("pay.example.com", &origin)?.build()?;
        let (created, _) =
            webauthn.start_passkey_registration(Uuid::new_v4(), "alice", "alice", None)?;
        let options = registration_options(&created);
        assert_eq!(
            options["authenticatorSelection"]["residentKey"],
            "preferred"
        );
        assert_eq!(
            options["authenticatorSelection"]["requireResidentKey"],
            false
        );

        let (request, state) = webauthn.start_discoverable_authentication()?;
        let saved = json!(state);
        let _: DiscoverableAuthentication = serde_json::from_value(saved)?;
        let public_key = json!(request.public_key);
        assert!(public_key["challenge"].is_string());
        assert!(
            public_key
                .get("allowCredentials")
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        );
        Ok(())
    }
}
