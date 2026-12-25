//! Negative address cache shared by all network scanners in one process.
use super::decoder::Movement;
use crate::storage::{bytes::Address, entity::receivers};
use anyhow::{Context, Result};
use fastbloom::AtomicBloomFilter;
use futures_util::TryStreamExt;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QuerySelect, Statement,
    StreamTrait,
};
use std::{sync::Arc, time::Instant};
use tokio::sync::{Mutex, OnceCell};

#[derive(Default)]
pub(crate) struct ReceiverFilter {
    state: Mutex<Option<Snapshot>>,
}

struct Snapshot {
    bloom: Arc<AtomicBloomFilter>,
    capacity: usize,
    inserted: usize,
    xmin: i64,
    started: Instant,
}

// A scanner already has all block headers before taking its first snapshot.
// Empty blocks need no database work. Backfills reuse one refresh for the batch.
pub(crate) type BatchFilter = OnceCell<Option<BatchSnapshot>>;

pub(crate) struct BatchSnapshot {
    known: Arc<AtomicBloomFilter>,
    pub(crate) destinations: Arc<Destinations>,
}

// A small, fixed-size summary of destinations before filtering. A false
// positive only costs a rescan. No transaction data is kept in memory.
pub(crate) struct Destinations {
    xmin: i64,
    addresses: AtomicBloomFilter,
}

impl Destinations {
    // Include transactions that were in flight at preview time. Unrelated
    // registrations on this or another network need not invalidate a batch.
    pub(crate) async fn changed(db: &DatabaseConnection, batches: &[&Self]) -> Result<bool> {
        let Some(xmin) = batches.iter().map(|batch| batch.xmin).min() else {
            return Ok(false);
        };
        let mut rows = db
            .stream_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT address, registered_xid FROM receivers WHERE registered_xid >= $1",
                [xmin.into()],
            ))
            .await?;
        while let Some(row) = rows.try_next().await? {
            let address: Address = row.try_get("", "address")?;
            let xid: i64 = row.try_get("", "registered_xid")?;
            if batches
                .iter()
                .any(|batch| xid >= batch.xmin && batch.addresses.contains(&address.0))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl ReceiverFilter {
    pub async fn retain(
        &self,
        db: &DatabaseConnection,
        batch: &BatchFilter,
        events: &mut Vec<Movement>,
    ) {
        if events.is_empty() {
            return;
        }
        let filter = batch.get_or_init(|| async {
            match self.refresh(db).await {
                Ok((known, xmin)) => Some(BatchSnapshot {
                    known,
                    destinations: Arc::new(Destinations {
                        xmin,
                        addresses: AtomicBloomFilter::with_num_bits(8192).hashes(4),
                    }),
                }),
                Err(error) => {
                    tracing::warn!(%error, "Receiver filter unavailable, using exact address lookup");
                    None
                }
            }
        }).await;
        if let Some(filter) = filter {
            events.retain(|event| {
                filter.destinations.addresses.insert(&event.address);
                filter.known.contains(&event.address)
            });
        }
    }

    async fn refresh(&self, db: &DatabaseConnection) -> Result<(Arc<AtomicBloomFilter>, i64)> {
        let requested = Instant::now();
        let mut state = self.state.lock().await;
        if let Some(snapshot) = state.as_mut() {
            // A concurrent chain may have started a newer read while we waited.
            if snapshot.started > requested {
                return Ok((snapshot.bloom.clone(), snapshot.xmin));
            }
            if snapshot.inserted < snapshot.capacity {
                snapshot.extend(db).await?;
                return Ok((snapshot.bloom.clone(), snapshot.xmin));
            }
        }
        let snapshot = Snapshot::build(db).await?;
        let bloom = (snapshot.bloom.clone(), snapshot.xmin);
        *state = Some(snapshot);
        Ok(bloom)
    }
}

impl Snapshot {
    async fn build(db: &DatabaseConnection) -> Result<Self> {
        let started = Instant::now();
        // Capture the lower bound BEFORE streaming, so inserts racing the
        // initial scan are either included here or picked up by extend().
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint AS xmin,
                    count(*) AS total FROM receivers",
            ))
            .await?
            .context("missing receiver count")?;
        let xmin = row.try_get("", "xmin")?;
        let count: i64 = row.try_get("", "total")?;
        let capacity = usize::try_from(count)?.saturating_mul(2).max(65_536);
        let bloom = AtomicBloomFilter::with_false_pos(0.001).expected_items(capacity);
        let mut rows = receivers::Entity::find()
            .select_only()
            .column(receivers::Column::Address)
            .into_tuple::<Address>()
            .stream(db)
            .await?;
        let mut inserted = 0;
        while let Some(address) = rows.try_next().await? {
            bloom.insert(&address.0);
            inserted += 1;
        }
        Ok(Self {
            bloom: Arc::new(bloom),
            capacity,
            inserted,
            xmin,
            started,
        })
    }

    async fn extend(&mut self, db: &DatabaseConnection) -> Result<()> {
        let started = Instant::now();
        // Transaction IDs are allocated before commit. Re-read from the oldest
        // transaction still active at the previous snapshot, never max(id)+1.
        // The sentinel gives us a new boundary even when there are no inserts.
        let query = Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint AS xmin, NULL::bytea AS address
             UNION ALL
             SELECT NULL, address FROM receivers WHERE registered_xid >= $1",
            [self.xmin.into()]);
        let mut rows = db.stream_raw(query).await?;
        let mut next = None;
        while let Some(row) = rows.try_next().await? {
            if let Some(address) = row.try_get::<Option<Address>>("", "address")? {
                if !self.bloom.insert(&address.0) {
                    self.inserted += 1;
                }
            } else {
                next = Some(row.try_get("", "xmin")?);
            }
        }
        // Failure or cancellation can only add bits. Publish progress last.
        self.xmin = next.context("missing receiver snapshot")?;
        self.started = started;
        Ok(())
    }
}
