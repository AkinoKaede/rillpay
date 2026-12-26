use super::plan::{CREATE2, FACTORY_CODE};
use crate::{
    blockchain::{decoder::number, pool},
    bounded_json, field, networks,
    sweeps::reconciliation::Fees,
};
use alloy::{
    primitives::{Address, Bytes, U256, hex},
    sol_types::SolCall,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

pub struct Rpc {
    pub id: i32,
    client: reqwest::Client,
    urls: Vec<Url>,
    pub public: bool,
}

impl Rpc {
    async fn connect(id: i32, raw: &str) -> Result<Self> {
        let url = networks::endpoint(raw)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Self::open(id, url, client).await
    }

    async fn open(id: i32, url: Url, client: reqwest::Client) -> Result<Self> {
        ensure!(matches!(url.scheme(), "http" | "https"), "Need an HTTP RPC");
        let rpc = Self {
            id,
            urls: vec![url],
            client,
            public: false,
        };
        ensure!(
            number(&rpc.request("eth_chainId", json!([])).await?)? == i64::from(id),
            "Wrong RPC chain, expected {id}"
        );
        ensure!(
            rpc.code(CREATE2).await?.as_ref() == FACTORY_CODE,
            "Missing or incompatible CREATE2 factory on {id}"
        );
        Ok(rpc)
    }

    pub fn endpoints(&self) -> Vec<String> {
        self.urls.iter().map(ToString::to_string).collect()
    }

    pub(super) async fn probe(id: i32, s: String) -> Result<(Self, i64)> {
        Self::connect(id, &s).await?.probed().await
    }

    /// Like `probe`, for an endpoint that needs its own client.
    pub(super) async fn probe_with(id: i32, url: Url, client: reqwest::Client) -> Result<Self> {
        Ok(Self::open(id, url, client).await?.probed().await?.0)
    }

    async fn probed(self) -> Result<(Self, i64)> {
        let id = self.id;
        let rpc = self;
        let height = rpc.height().await?;
        let tag = format!("0x{height:x}");
        let logs = rpc
            .request(
                "eth_getLogs",
                json!([{"fromBlock":tag,"toBlock":tag,"address":CREATE2}]),
            )
            .await?;
        ensure!(logs.is_array(), "Invalid logs on chain {id}");
        Ok((rpc, height))
    }

    pub async fn select(id: i32, configured: Option<&Vec<String>>) -> Result<Self> {
        if let Some(urls) = configured {
            let mut clients = Vec::new();
            for raw in urls.iter().filter(|raw| raw.starts_with("http")) {
                clients.push(Self::connect(id, raw).await?);
            }
            let mut rpc = clients.pop().context("Need an HTTP endpoint")?;
            rpc.urls = urls
                .iter()
                .map(|s| networks::endpoint(s))
                .collect::<Result<_>>()?;
            return Ok(rpc);
        }
        let seed = pool::seeds()?
            .into_iter()
            .find(|n| n.chain_id == id)
            .context("No RPC candidates")?;
        let mut nodes = stream::iter(
            seed.endpoints
                .into_iter()
                .filter(|s| s.starts_with("https://")),
        )
        .map(|s| Self::probe(id, s))
        .buffer_unordered(6);
        let mut chosen = Vec::new();
        let mut providers = std::collections::BTreeSet::new();
        while let Some(result) = nodes.next().await {
            let Ok((rpc, height)) = result else { continue };
            let provider = networks::provider_group(&rpc.urls[0])?.to_owned();
            if providers.insert(provider) {
                chosen.push((rpc, height));
                if chosen.len() >= 3 && chosen.iter().all(|(_, h)| h.abs_diff(height) <= 12) {
                    break;
                }
            }
        }
        chosen.sort_by_key(|(_, h)| *h);
        ensure!(
            chosen.len() >= 2,
            "Chain {id}: need two working public providers. Retry or set RILLPAY_RPC_{id}"
        );
        let median = chosen[chosen.len() / 2].1;
        chosen.retain(|(_, h)| h.abs_diff(median) <= 12);
        ensure!(
            chosen.len() >= 2,
            "Chain {id}: public providers disagree on height"
        );
        let (mut rpc, _) = chosen.pop().context("No providers")?;
        rpc.public = true;
        for (other, _) in chosen.into_iter().rev().take(2) {
            rpc.urls.extend(other.urls);
        }
        Ok(rpc)
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let urls = self
            .urls
            .iter()
            .filter(|url| url.scheme().starts_with("http"));
        if self.public {
            let results =
                futures_util::future::join_all(urls.map(|url| self.exchange(url, method, &params)))
                    .await;
            return crate::chain::agree(
                method,
                &results
                    .into_iter()
                    .filter_map(Result::ok)
                    .collect::<Vec<_>>(),
            )
            .with_context(|| format!("Chain {}", self.id));
        }
        let mut last = None;
        for url in urls {
            match self.exchange(url, method, &params).await {
                Ok(value) => return Ok(value),
                Err(error) => last = Some(error),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("No HTTP endpoint on {}", self.id)))
    }

    async fn exchange(&self, url: &Url, method: &str, params: &Value) -> Result<Value> {
        let response = self
            .client
            .post(url.clone())
            .json(&json!({
                "jsonrpc":"2.0","id":1,"method":method,"params":params
            }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)?;
        let mut reply = bounded_json(response, 1024 * 1024).await?;
        ensure!(
            reply["id"] == 1 && reply["error"].is_null() && reply.get("result").is_some(),
            "{method} failed on chain {} (RPC code {:?})",
            self.id,
            reply["error"]["code"].as_i64()
        );
        Ok(reply["result"].take())
    }

    pub async fn code(&self, address: Address) -> Result<Bytes> {
        Ok(serde_json::from_value(
            self.request("eth_getCode", json!([address, "latest"]))
                .await?,
        )?)
    }

    pub async fn call<C: SolCall>(&self, to: Address, call: C) -> Result<C::Return> {
        let data = hex::encode_prefixed(call.abi_encode());
        let result = self
            .request("eth_call", json!([{"to":to,"data":data},"latest"]))
            .await?;
        Ok(C::abi_decode_returns(&hex::decode(
            result.as_str().context("Invalid eth_call response")?,
        )?)?)
    }

    pub async fn height(&self) -> Result<i64> {
        number(&self.request("eth_blockNumber", json!([])).await?)
    }

    pub async fn balance(&self, address: Address) -> Result<U256> {
        Ok(serde_json::from_value(
            self.request("eth_getBalance", json!([address, "latest"]))
                .await?,
        )?)
    }

    pub async fn fees(&self) -> Result<Fees> {
        let price = serde_json::from_value(self.request("eth_gasPrice", json!([])).await?)?;
        let block = self
            .request("eth_getBlockByNumber", json!(["latest", false]))
            .await?;
        Fees::new(price, field(&block, "baseFeePerGas")?.parse()?).context("Invalid fee quote")
    }
}
