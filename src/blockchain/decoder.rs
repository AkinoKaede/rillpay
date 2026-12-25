use super::rpc::{RpcValue, Swept, Transfer};
use alloy::{
    primitives::{Address, B256, U256, hex},
    sol_types::SolEvent,
};
use anyhow::{Context, Result};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Direction {
    Incoming,
    Swept,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Movement {
    pub address: Address,
    pub contract: Address,
    pub units: U256,
    pub tx: B256,
    pub idx: i32,
    pub direction: Direction,
    pub position: i64,
}

pub(crate) fn number(v: &impl RpcValue) -> Result<i64> {
    Ok(i64::from_str_radix(
        v.text().context("RPC_ERROR")?.trim_start_matches("0x"),
        16,
    )?)
}
fn address(topic: &impl RpcValue) -> Result<Address> {
    let bytes = topic.text().context("RPC_ERROR")?.parse::<B256>()?;
    Ok(Address::from_slice(&bytes[12..]))
}
pub(super) fn native_event(tx: &impl RpcValue, events: &mut Vec<Movement>) -> Result<()> {
    if tx["to"].null() || tx["value"].text() == Some("0x0") {
        return Ok(());
    }
    let to: Address = tx.field("to")?.parse()?;
    let units: U256 = tx.field("value")?.parse()?;
    if !units.is_zero() {
        events.push(Movement {
            address: to,
            contract: Address::ZERO,
            units,
            tx: tx.field("hash")?.parse()?,
            idx: -1,
            direction: Direction::Incoming,
            position: number(&tx["transactionIndex"])?,
        });
    }
    Ok(())
}
pub(super) fn token_events(
    deployer: &str,
    logs: &impl RpcValue,
    events: &mut Vec<Movement>,
) -> Result<()> {
    static SWEPT: LazyLock<String> = LazyLock::new(|| Swept::SIGNATURE_HASH.to_string());
    static TRANSFER: LazyLock<String> = LazyLock::new(|| Transfer::SIGNATURE_HASH.to_string());
    for log in logs.items().context("RPC_ERROR")? {
        let topics = log["topics"].items().context("RPC_ERROR")?;
        let [signature, first, second] = topics else {
            continue;
        };
        let outgoing = signature.text() == Some(SWEPT.as_str())
            && log.field("address")?.eq_ignore_ascii_case(deployer);
        if !outgoing && signature.text() != Some(TRANSFER.as_str()) {
            continue;
        }
        // Anyone can emit this signature with data of any length. Skip it rather than
        // fail, or one hostile contract could stop the scan of a public network.
        let data = log["data"].text().context("RPC_ERROR")?;
        if data.len() != if outgoing { 130 } else { 66 } {
            continue;
        }
        let data = hex::decode(data)?;
        let units = U256::from_be_slice(&data[data.len() - 32..]);
        if units.is_zero() {
            continue;
        }
        // Swept indexes the receiver and asset. Transfer indexes the sender and receiver.
        let (receiver, contract) = if outgoing {
            (address(first)?, address(second)?)
        } else {
            (address(second)?, log.field("address")?.parse()?)
        };
        events.push(Movement {
            address: receiver,
            contract,
            units,
            tx: log.field("transactionHash")?.parse()?,
            idx: i32::try_from(number(&log["logIndex"])?)?,
            direction: if outgoing {
                Direction::Swept
            } else {
                Direction::Incoming
            },
            position: number(&log["transactionIndex"])?,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hostile_transfer_data_is_skipped_without_hiding_real_transfers() {
        let word = |byte: u8| json!(B256::with_last_byte(byte));
        let log = |data: String, index: &str| {
            json!({"address":Address::repeat_byte(7),"data":data,"logIndex":index,
                "topics":[Transfer::SIGNATURE_HASH, word(1), word(2)],
                "transactionHash":B256::repeat_byte(9),"transactionIndex":"0x0"})
        };
        let logs = json!([
            log("0x".into(), "0x0"),
            log(format!("0x{}", "00".repeat(100_000)), "0x1"),
            log(B256::with_last_byte(5).to_string(), "0x2"),
        ]);
        let mut events = Vec::new();
        token_events(&Address::ZERO.to_string(), &logs, &mut events).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].idx, events[0].units), (2, U256::from(5)));

        let scan_logs = sonic_rs::Value::parse(&serde_json::to_vec(&logs).unwrap()).unwrap();
        let mut scanned = Vec::new();
        token_events(&Address::ZERO.to_string(), &scan_logs, &mut scanned).unwrap();
        assert_eq!(scanned, events);
    }
}
