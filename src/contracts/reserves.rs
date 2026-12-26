//! Public read capacity for running gateways. Only bundled HTTPS providers
//! that pass the deployment verifier can join the in-memory pool.
use super::{Bundle, Rpc, verify};
use crate::{
    App,
    blockchain::pool::Seed,
    chain,
    networks::{Chain, Endpoint, endpoint, provider_group},
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use rand::seq::SliceRandom;
use std::{collections::BTreeSet, sync::PoisonError, time::Duration};
use tokio::time::timeout;
use url::Url;

const TARGET: usize = 4;

fn candidates(chain: &Chain, urls: &[String]) -> Vec<Url> {
    let mut groups = BTreeSet::new();
    let routing = chain.runtime.routing();
    let reserves = chain
        .reserves
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    for node in chain
        .http
        .iter()
        .chain(reserves.iter())
        .chain(&routing.nodes)
    {
        if let Ok(group) = provider_group(&node.url) {
            groups.insert(group.to_owned());
        }
    }
    urls.iter()
        .filter(|s| s.starts_with("https://"))
        .filter_map(|s| endpoint(s).ok())
        .filter(|url| routing.choice(url).is_none())
        .filter(|url| provider_group(url).is_ok_and(|group| groups.insert(group.to_owned())))
        .collect()
}

async fn verify(bundle: &Bundle, id: i32, url: Url) -> Result<Url> {
    let (rpc, _) = Rpc::probe(id, url.to_string()).await?;
    ready(&rpc, bundle).await?;
    Ok(url)
}

/// The same checks for an endpoint that an owner wants to use for payments.
pub(crate) async fn admit(app: &App, id: i32, url: Url, client: reqwest::Client) -> Result<()> {
    let bundle = app.deployment.as_ref().context("RPC_ROLE_UNSUPPORTED")?;
    ready(&Rpc::probe_with(id, url, client).await?, bundle).await
}

async fn ready(rpc: &Rpc, bundle: &Bundle) -> Result<()> {
    let (fees, _) = tokio::try_join!(rpc.fees(), rpc.balance(bundle.executor))?;
    ensure!(!fees.price.is_zero(), "Invalid gas price");
    verify::verify(rpc, bundle, true).await?;
    Ok(())
}

pub async fn worker(app: App, seed: Seed, stop: tokio::sync::watch::Receiver<bool>) {
    let net = app
        .networks
        .get(seed.chain_id)
        .expect("Active public chain");
    net.runtime
        .while_running_until(stop, || maintain(&app, net, seed.endpoints.clone()))
        .await;
}

async fn maintain(app: &App, chain: &Chain, mut endpoints: Vec<String>) {
    let bundle = app.deployment.as_ref().expect("Live deployment");
    let mut round = 0;
    loop {
        let mut current = chain
            .reserves
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        current.retain(|node| chain.automatic(&node.url));
        let previous = current.len();
        // Probe a bounded number of new groups, and periodically try a
        // replacement even if the existing providers still answer heights.
        let rotate = previous == TARGET && round == 0;
        if previous < TARGET || rotate {
            endpoints.shuffle(&mut rand::thread_rng());
            let mut probes = stream::iter(candidates(chain, &endpoints).into_iter().take(8))
                .map(|url| timeout(Duration::from_secs(20), verify(bundle, chain.id, url)))
                .buffer_unordered(2);
            while let Some(result) = probes.next().await {
                if let Ok(Ok(url)) = result {
                    current.push(Endpoint::new(url));
                    if current.len() >= TARGET + usize::from(rotate) {
                        break;
                    }
                }
            }
        }
        current.retain(|node| chain.automatic(&node.url));
        let mut ready = chain::matching_reserves(app, chain, current).await;
        ready.retain(|node| chain.automatic(&node.url));
        if ready.len() > TARGET {
            ready.remove(0);
        }
        if ready.len() != previous {
            tracing::info!(
                chain = chain.id,
                providers = ready.len(),
                "Public RPC reserves updated"
            );
        }
        *chain
            .reserves
            .write()
            .unwrap_or_else(PoisonError::into_inner) = ready;
        round = (round + 1) % 15;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{RwLock, atomic::AtomicUsize};

    #[test]
    fn candidate_groups_exclude_imported_nodes_and_live_reserves() {
        let chain = Chain {
            id: 56,
            evm_id: 56,
            public_rpc: true,
            start_block: 1,
            http: vec![Endpoint::new(endpoint("https://a.one.example").unwrap())],
            reserves: RwLock::new(vec![Endpoint::new(
                endpoint("https://two.example").unwrap(),
            )]),
            next_provider: AtomicUsize::new(0),
            runtime: crate::networks::Runtime::default(),
            ws: None,
            deployment: serde_json::Value::Null,
        };
        let urls = [
            "https://b.one.example/",
            "https://api.TWO.example./",
            "https://a.three.example/",
            "https://b.three.example/",
            "wss://four.example",
            "http://localhost",
        ]
        .map(String::from);
        let allowed = candidates(&chain, &urls);
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].as_str(), urls[2]);
    }
}
