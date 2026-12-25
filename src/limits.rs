use crate::App;
use anyhow::{Context, Result};
use std::sync::LazyLock;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
#[error("{code}")]
pub struct Limited {
    pub code: &'static str,
    pub seconds: u64,
}

impl Limited {
    pub fn addresses(seconds: u64) -> Self {
        Self {
            code: "TOO_MANY_ADDRESSES",
            seconds,
        }
    }
}

// Check all rolling windows together so a rejected request consumes no other quota.
// An empty member checks capacity before expensive work without charging it.
static ADMIT: LazyLock<redis::Script> = LazyLock::new(|| {
    redis::Script::new(
        r"
local clock = redis.call('TIME')
local now = clock[1] * 1000 + math.floor(clock[2] / 1000)
local wait = 0
for i, key in ipairs(KEYS) do
    local window = tonumber(ARGV[2*i])
    local max = tonumber(ARGV[2*i+1])
    redis.call('ZREMRANGEBYSCORE', key, '-inf', now - window)
    if redis.call('ZCARD', key) >= max then
        local first = redis.call('ZRANGE', key, 0, 0, 'WITHSCORES')
        wait = math.max(wait, tonumber(first[2]) + window - now)
    end
end
if wait == 0 and ARGV[1] ~= '' then
    for i, key in ipairs(KEYS) do
        redis.call('ZADD', key, now, ARGV[1])
        redis.call('PEXPIRE', key, tonumber(ARGV[2*i]) + 1000)
    end
end
return math.ceil(wait / 1000)
",
    )
});

async fn check(app: &App, windows: &[(String, u32, u32)], charge: bool) -> Result<u64> {
    let mut script = ADMIT.prepare_invoke();
    script.arg(if charge {
        Uuid::new_v4().to_string()
    } else {
        String::new()
    });
    for (key, seconds, max) in windows {
        script.key(key).arg(seconds * 1000).arg(*max);
    }
    script
        .invoke_async(&mut app.limits.clone())
        .await
        .context("LIMITER_UNAVAILABLE")
}

pub async fn minute(app: &App, scope: &str, max: u32) -> Result<()> {
    let seconds = check(app, &[(scope.to_owned(), 60, max)], true).await?;
    if seconds > 0 {
        return Err(Limited {
            code: "TOO_MANY_REQUESTS",
            seconds,
        }
        .into());
    }
    Ok(())
}

pub async fn addresses(
    app: &App,
    application_id: &str,
    client_network: Option<&str>,
    charge: bool,
) -> Result<()> {
    let mut windows = vec![(format!("addresses:application:{application_id}"), 60, 120)];
    if let Some(network) = client_network {
        windows.push((format!("addresses:network:{network}"), 3600, 30));
    }
    let seconds = check(app, &windows, charge).await?;
    if seconds > 0 {
        return Err(Limited::addresses(seconds).into());
    }
    Ok(())
}
