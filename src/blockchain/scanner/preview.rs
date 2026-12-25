use super::{BatchFilter, Bytes32, Policy, RpcValue, blocks, number};
use crate::{App, blockchain::receiver_filter::Destinations};
use anyhow::Result;
use sha2::{Digest, Sha256};
use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value};
use std::{collections::VecDeque, sync::Arc};

// One window per running chain. Only the existing pending_transfers rows
// carry payment details. Never retain RPC JSON across head samples.
const CAPACITY: usize = 1024;

struct Preview {
    height: i64,
    hash: Bytes32,
    transactions: [u8; 32],
    destinations: Option<Arc<Destinations>>,
}

// Compare the transaction list from the full read with the hash-only read.
// A truncated or differently ordered response must trigger a fresh scan.
fn transaction_digest(block: &Value, full: bool) -> Option<[u8; 32]> {
    let mut digest = Sha256::new();
    for tx in block["transactions"].as_array()? {
        let hash = if full { &tx["hash"] } else { tx };
        let hash = hash.as_str()?.parse::<Bytes32>().ok()?;
        digest.update(hash.0.as_slice());
    }
    Some(digest.finalize().into())
}

#[derive(Default)]
pub(super) struct PreviewCache {
    entries: VecDeque<Preview>,
    policy: Option<(String, i32)>,
}

impl PreviewCache {
    pub(super) fn sync(&mut self, policy: &Policy) {
        if !self
            .policy
            .as_ref()
            .is_some_and(|(mode, depth)| *mode == policy.mode && *depth == policy.depth)
        {
            self.entries.clear();
            self.policy = Some((policy.mode.clone(), policy.depth));
        }
        if let Some(last) = self.entries.back()
            && !policy
                .seen
                .as_ref()
                .is_some_and(|tip| tip.height == last.height && tip.hash == last.hash)
        {
            self.entries.clear();
        }
    }

    pub(super) fn remember(&mut self, batch: &[Value], filter: &BatchFilter) -> Result<()> {
        let destinations = match filter.get() {
            None => None, // No decoded movements in the entire batch.
            Some(Some(snapshot)) => Some(&snapshot.destinations),
            Some(None) => {
                self.entries.clear();
                return Ok(());
            }
        };
        for block in batch {
            let height = number(&block["number"])?;
            if self
                .entries
                .back()
                .is_some_and(|last| last.height + 1 != height)
            {
                self.entries.clear();
            }
            let Some(transactions) = transaction_digest(block, true) else {
                self.entries.clear();
                continue;
            };
            if self.entries.len() == CAPACITY {
                self.entries.pop_front();
            }
            self.entries.push_back(Preview {
                height,
                hash: block.field("hash")?.parse()?,
                transactions,
                destinations: destinations.cloned(),
            });
        }
        Ok(())
    }

    pub(super) fn discard_through(&mut self, height: i64) {
        while self.entries.front().is_some_and(|b| b.height <= height) {
            self.entries.pop_front();
        }
    }

    fn matches(&self, headers: &[Value]) -> bool {
        !headers.is_empty()
            && headers.len() <= self.entries.len()
            && self.entries.iter().zip(headers).all(|(entry, header)| {
                number(&header["number"]).ok() == Some(entry.height)
                    && header["hash"] == entry.hash.to_string()
                    && transaction_digest(header, false) == Some(entry.transactions)
            })
    }

    pub(super) async fn confirmed(
        &self,
        app: &App,
        chain: i32,
        first: i64,
        ready: i64,
        checked_tip: Option<&Value>,
    ) -> Result<Option<Vec<Value>>> {
        let (Some(front), Some(back)) = (self.entries.front(), self.entries.back()) else {
            return Ok(None);
        };
        if front.height != first {
            return Ok(None);
        }
        let last = ready.min(back.height);
        // Reuse the numbered tip or finality check from this same sample.
        let checked = checked_tip.filter(|tip| number(&tip["number"]).ok() == Some(last));
        let mut headers = if checked.is_some() && first == last {
            Vec::new()
        } else {
            blocks(
                app,
                chain,
                first,
                last - i64::from(checked.is_some()),
                false,
            )
            .await?
        };
        if let Some(tip) = checked
            && headers.len() as i64 == last - first
        {
            headers.push(tip.clone());
        }
        if !self.matches(&headers) {
            return Ok(None);
        }
        let mut batches: Vec<_> = self
            .entries
            .iter()
            .take(headers.len())
            .filter_map(|entry| entry.destinations.as_deref())
            .collect();
        batches.dedup_by(|a, b| std::ptr::eq(*a, *b));
        if Destinations::changed(&app.db, &batches).await? {
            return Ok(None);
        }
        Ok(Some(headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::B256;
    use sonic_rs::json;

    #[test]
    fn reuse_requires_the_same_canonical_block_and_transaction_order() -> Result<()> {
        let hash = B256::repeat_byte(3);
        let a = B256::repeat_byte(1);
        let b = B256::repeat_byte(2);
        let full = json!({"number":"0x7", "hash":hash, "transactions":[{"hash":a},{"hash":b}]});
        let header = json!({"number":"0x7", "hash":hash, "transactions":[a,b]});
        let mut cache = PreviewCache::default();
        let matches = |cache: &PreviewCache| cache.matches(std::slice::from_ref(&header));
        assert!(!matches(&cache));
        cache.remember(&[full], &BatchFilter::new())?;
        assert!(matches(&cache));
        for (key, value) in [
            ("number", json!("0x8")),
            ("hash", json!(B256::ZERO)),
            ("transactions", json!([b, a])),
            ("transactions", json!([a])),
        ] {
            let mut changed = header.clone();
            changed[key] = value;
            assert!(!cache.matches(&[changed]));
        }
        cache.discard_through(7);
        assert!(!matches(&cache));
        Ok(())
    }

    #[test]
    fn empty_blocks_are_bounded_and_invalidated_on_policy_or_tip_change() -> Result<()> {
        use crate::storage::entity::cursor_state;
        let hash = B256::repeat_byte(5);
        let mut cache = PreviewCache::default();
        let mut policy = Policy {
            mode: "confirmations".into(),
            depth: 15,
            pending: false,
            seen: None,
        };
        cache.sync(&policy);
        let block =
            |height| json!({"number":format!("0x{height:x}"),"hash":hash,"transactions":[]});
        let filter = BatchFilter::new();
        for height in 0..=CAPACITY {
            cache.remember(&[block(height)], &filter)?;
        }
        assert_eq!(cache.entries.len(), CAPACITY);
        assert!(cache.matches(&[block(1), block(2)]));
        policy.seen = Some(cursor_state::Model {
            chain: 56,
            height: CAPACITY as i64,
            hash: Bytes32(hash),
        });
        cache.sync(&policy);
        assert_eq!(cache.entries.len(), CAPACITY);
        policy.depth += 1;
        cache.sync(&policy);
        assert!(cache.entries.is_empty());
        cache.remember(&[block(CAPACITY)], &filter)?;
        policy.seen = None;
        cache.sync(&policy);
        assert!(cache.entries.is_empty());
        Ok(())
    }
}
