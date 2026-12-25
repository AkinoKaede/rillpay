use crate::bounded_json;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub struct Turnstile {
    pub site_key: String,
    secret: String,
    hostname: String,
}
impl Turnstile {
    pub fn from_env(hostname: &str) -> Result<Option<Self>> {
        let read = |k| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        match (read("TURNSTILE_SITE_KEY"), read("TURNSTILE_SECRET_KEY")) {
            (None, None) => Ok(None),
            (Some(site_key), Some(secret)) => Ok(Some(Self {
                site_key,
                secret,
                hostname: hostname.to_owned(),
            })),
            _ => bail!("Turnstile requires both TURNSTILE_SITE_KEY and TURNSTILE_SECRET_KEY"),
        }
    }
    pub async fn verify(
        &self,
        client: &reqwest::Client,
        data: &Value,
        ip: std::net::IpAddr,
    ) -> Result<()> {
        let token = data["captcha"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 2048)
            .context("CAPTCHA_REQUIRED")?;
        let response = client
            .post("https://challenges.cloudflare.com/turnstile/v0/siteverify")
            .json(&json!({"secret":self.secret,"response":token,"remoteip":ip}))
            .send()
            .await?
            .error_for_status()?;
        let result = bounded_json(response, 16384).await?;
        ensure!(
            result["success"] == true
                && result["hostname"] == self.hostname
                && result["action"] == "admin_login",
            "CAPTCHA_FAILED"
        );
        Ok(())
    }
}
