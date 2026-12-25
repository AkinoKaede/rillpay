use anyhow::{Result, ensure};
use sonic_rs::{JsonContainerTrait, JsonValueMutTrait, JsonValueTrait, Value};
use std::ops::Index;

// Keep validation and event decoding identical for scan responses and quorum reads.
pub(crate) trait RpcValue:
    Sized + for<'a> Index<&'a str, Output = Self> + PartialEq<bool>
{
    fn parse(bytes: &[u8]) -> Result<Self>;
    fn member(&self, key: &str) -> Option<&Self>;
    fn integer(&self) -> Option<i64>;
    fn text(&self) -> Option<&str>;
    fn null(&self) -> bool;
    fn items(&self) -> Option<&[Self]>;
    fn items_mut(&mut self) -> Option<&mut [Self]>;

    fn field(&self, key: &str) -> Result<&str> {
        crate::shared::checked_field(self[key].text())
    }
}

impl RpcValue for serde_json::Value {
    fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
    fn member(&self, key: &str) -> Option<&Self> {
        self.get(key)
    }
    fn integer(&self) -> Option<i64> {
        self.as_i64()
    }
    fn text(&self) -> Option<&str> {
        self.as_str()
    }
    fn null(&self) -> bool {
        self.is_null()
    }
    fn items(&self) -> Option<&[Self]> {
        self.as_array().map(Vec::as_slice)
    }
    fn items_mut(&mut self) -> Option<&mut [Self]> {
        self.as_array_mut().map(Vec::as_mut_slice)
    }
}

impl RpcValue for Value {
    fn parse(bytes: &[u8]) -> Result<Self> {
        // Sonic's diagnostics can include excerpts from the node response.
        let value = sonic_rs::from_slice(bytes).map_err(|_| anyhow::anyhow!("RPC_ERROR"))?;
        check_keys(&value, &mut Vec::new())?;
        Ok(value)
    }
    fn member(&self, key: &str) -> Option<&Self> {
        self.get(key)
    }
    fn integer(&self) -> Option<i64> {
        self.as_i64()
    }
    fn text(&self) -> Option<&str> {
        self.as_str()
    }
    fn null(&self) -> bool {
        self.is_null()
    }
    fn items(&self) -> Option<&[Self]> {
        self.as_array().map(sonic_rs::Array::as_slice)
    }
    fn items_mut(&mut self) -> Option<&mut [Self]> {
        self.as_array_mut().map(sonic_rs::Array::as_mut_slice)
    }
}

// Sonic retains duplicate keys and looks up the first one. Reject ambiguous
// evidence before any lookup, including escaped spellings of the same key.
fn check_keys<'a>(value: &'a Value, keys: &mut Vec<&'a str>) -> Result<()> {
    if let Some(object) = value.as_object() {
        keys.clear();
        keys.extend(object.iter().map(|(key, _)| key));
        keys.sort_unstable();
        ensure!(!keys.windows(2).any(|pair| pair[0] == pair[1]), "RPC_ERROR");
        for (_, child) in object {
            check_keys(child, keys)?;
        }
    } else if let Some(array) = value.as_array() {
        for child in array {
            check_keys(child, keys)?;
        }
    }
    Ok(())
}
