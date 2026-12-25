use crate::App;
use anyhow::{Context, Result, ensure};
use axum::{
    extract::{ConnectInfo, Request},
    middleware::Next,
};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::Response,
};
use ipnet::IpNet;
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

impl ClientIp {
    // The ingress owns X-Forwarded-For. Only the first item in the first field is authoritative.
    fn resolve(headers: &HeaderMap, peer: IpAddr) -> Self {
        let forwarded = headers
            .get("x-forwarded-for")
            .and_then(|v| v.as_bytes().split(|b| *b == b',').next())
            .and_then(|first| std::str::from_utf8(first).ok())
            .and_then(|raw| {
                let value = raw.trim();
                if let Some((address, zone)) = value.split_once('%') {
                    if zone.is_empty() {
                        return None;
                    }
                    return address.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
                }
                value.parse::<IpAddr>().ok()
            });
        Self(forwarded.unwrap_or(peer).to_canonical())
    }

    /// A single address asserted by an authenticated application, separate from its ingress IP.
    pub fn reported(value: &Value) -> Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        let address = value
            .as_str()
            .context("INVALID_CLIENT_IP")?
            .parse::<IpAddr>()
            .context("INVALID_CLIENT_IP")?;
        Ok(Some(Self(address.to_canonical())))
    }

    pub fn network(self) -> String {
        match self.0 {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => ipnet::Ipv6Net::new_assert(ip, 64).trunc().to_string(),
        }
    }

    pub fn allowed(self, stored: &Value) -> bool {
        let Some(networks) = stored.as_array() else {
            return false;
        };
        networks.is_empty()
            || networks.iter().any(|net| {
                net.as_str()
                    .and_then(|s| s.parse::<IpNet>().ok())
                    .is_some_and(|cidr| cidr.contains(&self.0))
            })
    }
}

pub fn normalize_allowlist(input: &Value) -> Result<Value> {
    let entries = input.as_array().context("INVALID_IP_ALLOWLIST")?;
    ensure!(entries.len() <= 100, "INVALID_IP_ALLOWLIST");
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries {
        let raw = entry.as_str().context("INVALID_IP_ALLOWLIST")?.trim();
        let mut prefix = raw.parse::<IpNet>().context("INVALID_IP_ALLOWLIST")?;
        if let IpNet::V6(v6) = prefix
            && let Some(v4) = v6.addr().to_ipv4_mapped()
        {
            let bits = v6
                .prefix_len()
                .checked_sub(96)
                .context("INVALID_IP_ALLOWLIST")?;
            prefix = IpNet::new(v4.into(), bits).context("INVALID_IP_ALLOWLIST")?;
        }
        let cidr = prefix.trunc().to_string();
        if !result.contains(&cidr) {
            result.push(cidr);
        }
    }
    Ok(json!(result))
}

pub async fn admit(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    mut request: Request,
    next: Next,
) -> Response {
    let client = ClientIp::resolve(request.headers(), peer.ip());
    let network = client.network();
    let login = matches!(
        params.get("action").map(String::as_str),
        Some(
            "auth-login"
                | "auth-login-finish"
                | "auth-register"
                | "auth-register-finish"
                | "auth-passkey"
                | "auth-passkey-finish"
        )
    );
    for (scope, rpm) in [("api", 300), ("login", 20)] {
        if scope == "login" && !login {
            continue;
        }
        if let Err(err) =
            crate::limits::minute(&app, &format!("network:{scope}:{network}"), rpm).await
        {
            return super::response(Err(err));
        }
    }
    request.extensions_mut().insert(client);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resolve(value: &str) -> ClientIp {
        let mut headers = HeaderMap::new();
        headers.append("x-forwarded-for", value.parse().unwrap());
        headers.append("x-forwarded-for", "198.51.100.8".parse().unwrap());
        headers.insert("x-real-ip", "198.51.100.9".parse().unwrap());
        ClientIp::resolve(&headers, "::ffff:192.0.2.1".parse().unwrap())
    }
    #[test]
    fn first_forwarded_ip_or_connection_peer() {
        assert_eq!(
            resolve(" 203.0.113.7 , 198.51.100.1").network(),
            "203.0.113.7"
        );
        for invalid in [
            "",
            ", 203.0.113.7",
            "invalid, 203.0.113.7",
            "192.0.2.4%eth0",
        ] {
            assert_eq!(resolve(invalid).network(), "192.0.2.1");
        }
        assert_eq!(resolve("::ffff:192.0.2.2").network(), "192.0.2.2");
        assert_eq!(resolve("fe80::1%en0").network(), "fe80::/64");
        assert_eq!(
            resolve("2001:db8:1:2::1").network(),
            resolve("2001:db8:1:2:ffff::abcd").network()
        );
    }
    #[test]
    fn reported_address_must_be_a_single_ip() {
        assert_eq!(ClientIp::reported(&Value::Null).unwrap(), None);
        assert_eq!(
            ClientIp::reported(&json!("::ffff:192.0.2.1"))
                .unwrap()
                .unwrap()
                .network(),
            "192.0.2.1"
        );
        assert_eq!(
            ClientIp::reported(&json!("2001:db8::2"))
                .unwrap()
                .unwrap()
                .network(),
            "2001:db8::/64"
        );
        for invalid in [
            json!("192.0.2.1:80"),
            json!("192.0.2.1, 192.0.2.2"),
            json!(""),
            json!(12),
        ] {
            assert!(ClientIp::reported(&invalid).is_err());
        }
    }

    #[test]
    fn cidrs_match_exact_addresses_independently_of_rate_limit_groups() {
        let nets = normalize_allowlist(&json!([
            "192.0.2.12/24",
            "::ffff:192.0.2.1/120",
            "2001:db8::1/128"
        ]))
        .unwrap();
        assert_eq!(nets, json!(["192.0.2.0/24", "2001:db8::1/128"]));
        assert!(resolve("::ffff:192.0.2.44").allowed(&nets));
        assert!(resolve("2001:db8::1").allowed(&nets));
        assert!(!resolve("2001:db8::2").allowed(&nets));
        assert!(resolve("2001:db8::2").allowed(&json!([])));
        assert!(normalize_allowlist(&json!(["::ffff:192.0.2.1/80"])).is_err());
        assert!(normalize_allowlist(&json!(vec!["192.0.2.1/32"; 101])).is_err());
    }
}
