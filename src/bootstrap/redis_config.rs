use anyhow::{Context, Result, ensure};
use redis::{Client, IntoConnectionInfo};
use std::env::VarError;
use url::Url;

pub(super) struct RedisClients {
    pub queue: Client,
    pub auth: Client,
    pub limits: Client,
    pub cache: Client,
}

fn db_index(key: &str, value: &str) -> Result<i64> {
    value
        .parse::<u32>()
        .ok()
        .filter(|n| n.to_string() == value)
        .map(i64::from)
        .with_context(|| format!("Invalid Redis database index in {key}"))
}

impl RedisClients {
    pub(super) fn load(read: impl Fn(&str) -> Result<String, VarError>) -> Result<Self> {
        let raw = read("REDIS_URL").context("Missing or invalid REDIS_URL")?;
        let url = Url::parse(raw.trim()).context("Invalid REDIS_URL")?;
        ensure!(
            matches!(url.scheme(), "redis" | "rediss" | "valkey" | "valkeys")
                && !url.query_pairs().any(|(key, _)| key == "db"),
            "Use REDIS_URL with an optional /db path, e.g. redis://localhost:6379/0"
        );
        let path_db = match url.path() {
            "" | "/" => None,
            path => Some(db_index(
                "REDIS_URL",
                path.strip_prefix('/').context("Invalid REDIS_URL")?,
            )?),
        };
        let override_db = |key: &str| -> Result<Option<i64>> {
            match read(key) {
                Err(VarError::NotPresent) => Ok(None),
                Err(err) => Err(err).with_context(|| format!("Invalid {key}")),
                Ok(value) if value.trim().is_empty() => Ok(None),
                Ok(value) => db_index(key, value.trim()).map(Some),
            }
        };
        let global = override_db("REDIS_DB")?;
        ensure!(
            global.is_none() || path_db.is_none() || global == path_db,
            "REDIS_DB conflicts with REDIS_URL"
        );
        let base = url.into_connection_info().context("Invalid REDIS_URL")?;
        let client = |key, default| -> Result<Client> {
            let db = override_db(key)?.or(global).or(path_db).unwrap_or(default);
            let settings = base.redis_settings().clone().set_db(db);
            Ok(Client::open(base.clone().set_redis_settings(settings))?)
        };
        Ok(Self {
            queue: client("REDIS_DB_QUEUE", 0)?,
            auth: client("REDIS_DB_AUTH", 1)?,
            limits: client("REDIS_DB_LIMITS", 2)?,
            cache: client("REDIS_DB_CACHE", 3)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn databases(url: &str, vars: &[(&str, &str)]) -> Result<[i64; 4]> {
        let clients = RedisClients::load(|key| {
            if key == "REDIS_URL" {
                return Ok(url.to_owned());
            }
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
                .ok_or(VarError::NotPresent)
        })?;
        Ok([clients.queue, clients.auth, clients.limits, clients.cache]
            .map(|client| client.get_connection_info().redis_settings().db()))
    }

    #[test]
    fn defaults_and_overrides() -> Result<()> {
        assert_eq!(databases("redis://localhost/", &[])?, [0, 1, 2, 3]);
        assert_eq!(
            databases("redis://localhost", &[("REDIS_DB", " ")])?,
            [0, 1, 2, 3]
        );
        assert_eq!(databases("redis://localhost/0", &[])?, [0; 4]);
        assert_eq!(
            databases("redis://localhost/5", &[("REDIS_DB_QUEUE", "7")])?,
            [7, 5, 5, 5]
        );
        assert_eq!(
            databases(
                "rediss://localhost:6380",
                &[
                    ("REDIS_DB", "6"),
                    ("REDIS_DB_AUTH", " 8 "),
                    ("REDIS_DB_LIMITS", "9"),
                    ("REDIS_DB_CACHE", "12"),
                ]
            )?,
            [6, 8, 9, 12]
        );
        assert_eq!(
            databases("redis://localhost/6", &[("REDIS_DB", "6")])?,
            [6; 4]
        );
        Ok(())
    }

    #[test]
    fn rejects_conflicting_or_invalid_settings() {
        assert!(databases("redis://localhost/7", &[("REDIS_DB", "8")]).is_err());
        assert!(databases("redis://localhost?db=1", &[]).is_err());
        assert!(databases("redis://localhost//2", &[]).is_err());
        for invalid in ["-1", "+1", "01", "1.5", "abc", "4294967296"] {
            assert!(databases(&format!("redis://localhost/{invalid}"), &[]).is_err());
            assert!(databases("redis://localhost", &[("REDIS_DB", invalid)]).is_err());
            assert!(databases("redis://localhost", &[("REDIS_DB_CACHE", invalid)]).is_err());
        }
    }
}
