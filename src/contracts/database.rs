use super::{
    plan::{Bundle, Plan, STEP_NAMES, Step},
    rpc::Rpc,
};
use crate::{blockchain::pool, networks, storage};
use alloy::primitives::{Address, Bytes};
use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use std::{collections::BTreeMap, path::Path};

fn sql(query: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}

pub async fn store(dir: &Path, bundle: &Bundle, nodes: &[Rpc]) -> Result<()> {
    bundle.validate()?;
    let version = i32::try_from(bundle.version).context("Invalid deployment version")?;
    let db = storage::connect().await?;
    let key = pool::key(&dir.join("rpc.key"))?;
    let tx = db.begin().await?;
    tx.execute_unprepared("SELECT pg_advisory_xact_lock(17290, 25)")
        .await?;
    let plan = &bundle.plan;
    let owner = plan.owner.to_vec();
    let executor = bundle.executor.to_vec();
    tx.execute_raw(sql(
        "INSERT INTO contract_deployments(version,owner,executor)
         VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
        vec![
            version.into(),
            owner.clone().into(),
            executor.clone().into(),
        ],
    ))
    .await?;
    ensure!(
        tx.query_one_raw(sql(
            "SELECT 1 FROM contract_deployments WHERE version=$1 AND owner=$2 AND executor=$3",
            vec![version.into(), owner.into(), executor.into()]
        ))
        .await?
        .is_some(),
        "Production release, owner or executor mismatch"
    );
    for step in &plan.steps {
        tx.execute_raw(sql(
            "INSERT INTO contract_artifacts(name,address,init_code)
             VALUES($1,$2,$3) ON CONFLICT(name) DO NOTHING",
            vec![
                step.name.clone().into(),
                step.address.to_vec().into(),
                step.data.to_vec().into(),
            ],
        ))
        .await?;
    }
    ensure!(
        load_plan(&tx, plan.owner).await? == *plan,
        "Conflicting contract artifacts"
    );
    let existing = tx
        .query_all_raw(sql("SELECT chain FROM chain_deployments", vec![]))
        .await?
        .into_iter()
        .map(|row| row.try_get::<i32>("", "chain"))
        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
    for rpc in nodes {
        let id = rpc.id;
        let deployment = &bundle.chains[&id];
        let encoded = serde_json::to_string(&rpc.endpoints())?;
        let encrypted = pool::seal(&key, &format!("deployment/{id}/{}", rpc.public), &encoded)?;
        let values = vec![
            id.into(),
            deployment.start_block.into(),
            serde_json::to_value(&deployment.transactions)?.into(),
            rpc.public.into(),
            encrypted.into(),
        ];
        let result = tx.execute_raw(sql(
            "INSERT INTO chain_deployments(chain,start_block,transactions,public_rpc,encrypted_endpoints)
             VALUES($1,$2,$3,$4,$5) ON CONFLICT(chain) DO UPDATE SET
             verified_at=now(),public_rpc=excluded.public_rpc,encrypted_endpoints=excluded.encrypted_endpoints
             WHERE chain_deployments.start_block=excluded.start_block",
             values,
        )).await?;
        ensure!(
            result.rows_affected() == 1,
            "Conflicting start block for chain {id}"
        );
    }
    // Validate the complete set, including chains from earlier imports.
    let (_, networks) = load(&tx, dir).await?.context("Empty deployment")?;
    storage::sync_assets(&tx, &networks).await?;
    pool::seed(&tx).await?;
    // Importing credentials again must never change a running network or its cursor.
    for rpc in nodes.iter().filter(|rpc| !existing.contains(&rpc.id)) {
        tx.execute_raw(sql(
            "UPDATE rpc_networks SET accepting=false, disabled=true, start_at_head=true WHERE chain=$1",
            vec![rpc.id.into()],
        )).await?;
    }
    ensure!(
        networks.iter().count() >= nodes.len(),
        "Incomplete deployment"
    );
    tx.commit().await?;
    Ok(())
}

async fn load_plan(db: &impl ConnectionTrait, owner: Address) -> Result<Plan> {
    let rows = db
        .query_all_raw(sql(
            "SELECT name,address,init_code FROM contract_artifacts",
            vec![],
        ))
        .await?;
    ensure!(rows.len() == STEP_NAMES.len(), "Incomplete stored release");
    let mut by_name = BTreeMap::new();
    for row in rows {
        let name: String = row.try_get("", "name")?;
        let address_bytes: Vec<u8> = row.try_get("", "address")?;
        let code: Vec<u8> = row.try_get("", "init_code")?;
        let address = Address::try_from(address_bytes.as_slice())?;
        ensure!(
            by_name
                .insert(
                    name.clone(),
                    Step {
                        name,
                        address,
                        data: Bytes::from(code),
                    },
                )
                .is_none(),
            "Duplicate contract artifact"
        );
    }
    let mut ordered = Vec::with_capacity(STEP_NAMES.len());
    for name in STEP_NAMES {
        ordered.push(
            by_name
                .remove(name)
                .with_context(|| format!("Missing contract artifact {name}"))?,
        );
    }
    let steps: [Step; 5] = ordered
        .try_into()
        .map_err(|_| anyhow::anyhow!("Incomplete stored release"))?;
    Plan::from_steps(owner, steps)
}

async fn load(
    db: &impl ConnectionTrait,
    dir: &Path,
) -> Result<Option<(Bundle, networks::Networks)>> {
    let Some(set) = db
        .query_one_raw(sql(
            "SELECT version,owner,executor FROM contract_deployments",
            vec![],
        ))
        .await?
    else {
        return Ok(None);
    };
    let version =
        u32::try_from(set.try_get::<i32>("", "version")?).context("Unknown deployment version")?;
    let owner = Address::try_from(set.try_get::<Vec<u8>>("", "owner")?.as_slice())?;
    let executor = Address::try_from(set.try_get::<Vec<u8>>("", "executor")?.as_slice())?;
    let plan = load_plan(db, owner).await?;
    let mut bundle = Bundle {
        version,
        plan,
        executor,
        chains: BTreeMap::new(),
    };
    let path = dir.join("rpc.key");
    ensure!(
        path.try_exists()?,
        "Restore rpc.key for imported deployments"
    );
    let key = pool::key(&path)?;
    let mut manifests = BTreeMap::new();
    let mut urls = BTreeMap::new();
    for row in db
        .query_all_raw(sql(
            "SELECT chain,start_block,transactions,public_rpc,encrypted_endpoints FROM chain_deployments",
            vec![],
        ))
        .await?
    {
        let id = row.try_get::<i32>("", "chain")?;
        if id == networks::RETIRED_BLAST {
            continue;
        }
        let public: bool = row.try_get("", "public_rpc")?;
        let sealed = row.try_get("", "encrypted_endpoints")?;
        let raw = pool::open(&key, &format!("deployment/{id}/{public}"), sealed)?;
        urls.insert(id, serde_json::from_str(&raw)?);
        let mut record = bundle.manifest(id, row.try_get("", "start_block")?);
        record.transactions = serde_json::from_value(row.try_get("", "transactions")?)?;
        let mut data = serde_json::to_value(&record)?;
        bundle.chains.insert(id, record);
        data["public_rpc"] = public.into();
        manifests.insert(id, data);
    }
    bundle.validate()?;
    if bundle.chains.is_empty() {
        return Ok(None);
    }
    Ok(Some((bundle, networks::from_manifests(manifests, urls)?)))
}

pub async fn live(db: &DatabaseConnection, dir: &Path) -> Result<(Bundle, networks::Networks)> {
    load(db, dir)
        .await?
        .context("No live deployment. Import a verified handoff with rillpay contracts import")
}

// A re-import may refresh public candidates. Keep operator-selected credentials
// unless an explicit override was supplied on the server.
pub async fn stored(
    dir: &Path,
    configured: &mut BTreeMap<i32, Vec<String>>,
) -> Result<Option<Bundle>> {
    let db = storage::connect().await?;
    let Some((bundle, networks)) = load(&db, dir).await? else {
        return Ok(None);
    };
    for chain in networks.iter().filter(|c| !c.public_rpc) {
        configured.entry(chain.id).or_insert_with(|| {
            chain
                .http
                .iter()
                .map(|e| &e.url)
                .chain(&chain.ws)
                .map(ToString::to_string)
                .collect()
        });
    }
    Ok(Some(bundle))
}
