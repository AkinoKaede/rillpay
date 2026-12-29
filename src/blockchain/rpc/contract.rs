use super::rpc;
use crate::{App, field, storage};
use alloy::{
    primitives::{Address, hex},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use storage::bytes::{self, Bytes32};

sol! {
    function predict(bytes32 salt) external view returns(address);
    function transfer(address to,uint256 amount) external returns(bool);
    function decimals() external view returns(uint8);
    function symbol() external view returns(string);
    function availability(address[] assets) external view returns(bool[]);
    function available(address asset) external view returns(bool);
    function validDestination(address wallet) external view returns(bool);
    function allowedAssets(address token) external view returns(bool);
    function setWallets(address[] wallets);
    function wallets() external view returns(address[]);
    event Transfer(address indexed from,address indexed to,uint256 amount);
    event Swept(address indexed receiver,address indexed asset,address recipient,uint256 amount);
}

async fn call<C: SolCall>(app: &App, chain: i32, to: &str, call: C) -> Result<C::Return> {
    let data = rpc(
        app,
        chain,
        "eth_call",
        json!([{"to":to,"data":hex::encode_prefixed(call.abi_encode())},"latest"]),
    )
    .await?;
    let bytes = hex::decode(data.as_str().context("RPC_ERROR")?).context("RPC_ERROR")?;
    C::abi_decode_returns(&bytes).context("RPC_ERROR")
}

pub fn predict(app: &App, salt: Bytes32) -> Result<bytes::Address> {
    let deployer = field(app.networks.shared()?, "deployer")?.parse()?;
    Ok(bytes::Address(crate::contracts::receiver_address(
        deployer, salt.0,
    )))
}

pub async fn available(app: &App, chain: i32, asset: Address) -> Result<bool> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    call(app, chain, registry, availableCall { asset }).await
}

pub async fn registry_availability(
    app: &App,
    chain: i32,
    assets: Vec<Address>,
) -> Result<Vec<bool>> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    let count = assets.len();
    let flags = call(app, chain, registry, availabilityCall { assets }).await?;
    ensure!(flags.len() == count, "RPC_ERROR");
    Ok(flags)
}

// Catalog reads are shared briefly. Issuing any address always performs a fresh check.
pub async fn availability(app: &App, chain: i32, assets: Vec<Address>) -> Result<Vec<bool>> {
    use redis::AsyncCommands;
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    let query = availabilityCall { assets };
    let key = format!(
        "availability:{chain}:{registry}:{}",
        alloy::primitives::keccak256(query.abi_encode())
    );
    let mut cache = app.cache.clone();
    if let Ok(Some(bytes)) = cache.get::<_, Option<Vec<u8>>>(&key).await
        && bytes.len() == query.assets.len()
    {
        return Ok(bytes.into_iter().map(|byte| byte == 1).collect());
    }
    let flags = registry_availability(app, chain, query.assets).await?;
    let bytes: Vec<_> = flags.iter().copied().map(u8::from).collect();
    let _ = cache.set_ex::<_, _, ()>(key, bytes, 10).await;
    Ok(flags)
}

pub async fn check_destinations(app: &App, chain: i32) -> Result<()> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, SelectExt};
    use storage::entity::receivers;
    // Before first deployment an issued receiver has no code for the registry to inspect.
    let wallets = wallets(app, chain).await?;
    ensure!(
        !wallets.is_empty()
            && !receivers::Entity::find()
                .filter(receivers::Column::Address.is_in(wallets.into_iter().map(bytes::Address)))
                .exists(&app.db)
                .await?,
        "INVALID_DESTINATION"
    );
    Ok(())
}

const DESTINATIONS_TTL_SECS: u64 = 60;

pub async fn wallets(app: &App, chain: i32) -> Result<Vec<Address>> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    call(app, chain, registry, walletsCall {}).await
}

pub async fn destinations(app: &App, chain: i32, refresh: bool) -> Result<Value> {
    use redis::AsyncCommands;
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    let key = format!("destinations:{chain}:{registry}");
    let mut cache = app.cache.clone();
    if !refresh
        && let Ok(Some(cached)) = cache.get::<_, Option<String>>(&key).await
        && let Ok(value @ Value::Array(_)) = serde_json::from_str::<Value>(&cached)
    {
        return Ok(value);
    }
    let list = Value::Array(
        wallets(app, chain)
            .await?
            .into_iter()
            .map(|wallet| json!(wallet.to_checksum(None)))
            .collect(),
    );
    if let Ok(encoded) = serde_json::to_string(&list) {
        let _ = cache
            .set_ex::<_, _, ()>(key, encoded, DESTINATIONS_TTL_SECS)
            .await;
    }
    Ok(list)
}

pub async fn require_allowed_asset(app: &App, chain: i32, token: Address) -> Result<()> {
    let registry = field(&app.networks.get(chain)?.deployment, "registry")?;
    ensure!(
        call(app, chain, registry, allowedAssetsCall { token }).await?,
        "ASSET_NOT_ALLOWED"
    );
    Ok(())
}

pub async fn token_decimals(app: &App, chain: i32, token: Address, ticker: &str) -> Result<i32> {
    let to = token.to_string();
    ensure!(
        call(app, chain, &to, symbolCall {})
            .await?
            .eq_ignore_ascii_case(ticker),
        "SYMBOL_MISMATCH"
    );
    let decimals = call(app, chain, &to, decimalsCall {}).await?;
    ensure!(decimals <= 36, "INVALID_DECIMALS");
    Ok(decimals.into())
}
