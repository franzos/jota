use anyhow::{Context, Result};
use base64ct::{Base64, Encoding};
use iota_sdk::types::{ObjectId, SenderSignedTransaction, TransactionEffectsV1};
use serde_json::Value;

use super::transfer::extract_transfer_amount;
use crate::wallet::Network;

pub struct TransferResult {
    pub digest: String,
    pub status: String,
    pub net_gas_usage: i64,
}

impl From<&TransactionEffectsV1> for TransferResult {
    fn from(effects: &TransactionEffectsV1) -> Self {
        Self {
            digest: effects.transaction_digest.to_string(),
            status: format!("{:?}", effects.status),
            net_gas_usage: effects.gas_cost_summary.net_gas_usage(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NetworkStatus {
    pub epoch: u64,
    pub reference_gas_price: u64,
    pub network: Network,
    pub node_url: String,
}

#[derive(Debug, Clone)]
pub struct TransactionDetailsSummary {
    pub digest: String,
    pub status: String,
    pub sender: String,
    pub recipient: Option<String>,
    pub amount: Option<u64>,
    pub fee: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct StakedIotaSummary {
    pub object_id: ObjectId,
    pub pool_id: ObjectId,
    pub principal: u64,
    pub stake_activation_epoch: u64,
    pub estimated_reward: Option<u64>,
    pub status: StakeStatus,
    pub validator_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatorSummary {
    pub address: String,
    pub name: String,
    pub staking_pool_id: ObjectId,
    pub commission_rate: u32,
    pub apy: u32,
    pub staking_pool_iota_balance: u64,
    pub image_url: Option<String>,
    /// Age of the validator in epochs (current_epoch - activation_epoch).
    pub age_epochs: u64,
}

#[derive(Debug, Clone)]
pub struct TokenBalance {
    pub coin_type: String,
    pub coin_object_count: u64,
    pub total_balance: u128,
}

#[derive(Debug, Clone)]
pub struct CoinMeta {
    pub coin_type: String,
    pub symbol: String,
    pub decimals: u8,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StakeStatus {
    Active,
    Pending,
    Unstaked,
}

impl std::fmt::Display for StakeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Active => write!(f, "active"),
            Self::Pending => write!(f, "pending"),
            Self::Unstaked => write!(f, "unstaked"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransactionFilter {
    All,
    In,
    Out,
}

impl std::str::FromStr for TransactionFilter {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "in" => Ok(Self::In),
            "out" => Ok(Self::Out),
            "all" => Ok(Self::All),
            other => Err(format!(
                "Unknown transaction filter: '{other}'. Use 'in', 'out', or 'all'."
            )),
        }
    }
}

impl TransactionFilter {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        s.and_then(|s| s.parse().ok()).unwrap_or(Self::All)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransactionDirection {
    In,
    Out,
}

#[derive(Debug, Clone)]
pub struct NftSummary {
    pub object_id: ObjectId,
    pub object_type: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub image_url: Option<String>,
}

impl std::fmt::Display for TransactionDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::In => write!(f, "in"),
            Self::Out => write!(f, "out"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransactionSummary {
    pub digest: String,
    pub direction: Option<TransactionDirection>,
    pub timestamp: Option<String>,
    pub sender: Option<String>,
    pub amount: Option<u64>,
    /// Net gas fee in nanos (computation + storage - rebate).
    pub fee: Option<u64>,
    /// Epoch in which this transaction was executed.
    pub epoch: u64,
    /// Lamport version — monotonically increasing, used for chronological sorting.
    pub lamport_version: u64,
}

/// Build a `TransactionSummary` from a GraphQL transaction node.
///
/// Only the amount depends on the transaction's BCS, so an entry the SDK can't decode
/// is shown without one.
pub(super) fn transaction_summary_from_node(
    node: &Value,
    direction: TransactionDirection,
) -> Result<TransactionSummary> {
    let effects = &node["effects"];
    let gas = &effects["gasEffects"]["gasSummary"];
    let cost = |field: &str| gas[field].as_str().and_then(|s| s.parse::<i128>().ok());
    let net = cost("computationCost")
        .zip(cost("storageCost"))
        .zip(cost("storageRebate"))
        .map(|((computation, storage), rebate)| computation + storage - rebate);

    Ok(TransactionSummary {
        digest: node["digest"]
            .as_str()
            .context("Transaction without a digest")?
            .to_string(),
        direction: Some(direction),
        timestamp: None,
        sender: node["sender"]["address"].as_str().map(str::to_string),
        amount: node["bcs"].as_str().and_then(transfer_amount_from_bcs),
        fee: net.and_then(|n| u64::try_from(n).ok()).filter(|&f| f > 0),
        epoch: effects["epoch"]["epochId"]
            .as_u64()
            .context("Transaction without an epoch")?,
        lamport_version: effects["lamportVersion"]
            .as_u64()
            .context("Transaction without a lamport version")?,
    })
}

fn transfer_amount_from_bcs(bcs: &str) -> Option<u64> {
    let bytes = Base64::decode_vec(bcs).ok()?;
    let signed: SenderSignedTransaction = bcs::from_bytes(&bytes).ok()?;
    let v1 = signed.signed_transaction().transaction.as_opt_v1()?;
    extract_transfer_amount(&v1.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iota_sdk::types::{
        Address, Argument, Command, GasPayment, Input, ProgrammableTransaction, SplitCoins,
        Transaction, TransactionExpiration, TransactionKind, TransactionV1, TransferObjects,
    };
    use serde_json::json;

    fn node(bcs: String) -> Value {
        json!({
            "digest": "GoRzJLeV6Fs9NdoHHmZYrrqqfpQomqQW18VzgR8E9KuY",
            "sender": { "address": "0x07" },
            "bcs": bcs,
            "effects": {
                "epoch": { "epochId": 771 },
                "lamportVersion": 1278045755u64,
                "gasEffects": { "gasSummary": {
                    "computationCost": "2000000",
                    "storageCost": "6368800",
                    "storageRebate": "6000000",
                }},
            },
        })
    }

    fn transfer_bcs(amount: u64) -> String {
        let transaction = Transaction::V1(TransactionV1 {
            kind: TransactionKind::Programmable(ProgrammableTransaction {
                inputs: vec![
                    Input::Pure(bcs::to_bytes(&Address::ZERO).unwrap()),
                    Input::Pure(bcs::to_bytes(&amount).unwrap()),
                ],
                commands: vec![
                    Command::SplitCoins(SplitCoins {
                        coin: Argument::Gas,
                        amounts: vec![Argument::Input(1)],
                    }),
                    Command::TransferObjects(TransferObjects {
                        objects: vec![Argument::Result(0)],
                        address: Argument::Input(0),
                    }),
                ],
            }),
            sender: Address::ZERO,
            gas_payment: GasPayment {
                objects: vec![],
                owner: Address::ZERO,
                price: 1000,
                budget: 1000,
            },
            expiration: TransactionExpiration::None,
        });
        let signed = SenderSignedTransaction::new(transaction, vec![]);
        Base64::encode_string(&bcs::to_bytes(&signed).unwrap())
    }

    #[test]
    fn summary_of_a_transfer() {
        let node = node(transfer_bcs(1_500));
        let tx = transaction_summary_from_node(&node, TransactionDirection::Out).unwrap();
        assert_eq!(tx.digest, "GoRzJLeV6Fs9NdoHHmZYrrqqfpQomqQW18VzgR8E9KuY");
        assert_eq!(tx.direction, Some(TransactionDirection::Out));
        assert_eq!(tx.sender.as_deref(), Some("0x07"));
        assert_eq!(tx.amount, Some(1_500));
        assert_eq!(tx.fee, Some(2_368_800));
        assert_eq!(tx.epoch, 771);
        assert_eq!(tx.lamport_version, 1278045755);
    }

    #[test]
    fn undecodable_transaction_has_no_amount() {
        for bcs in ["", "not base64!", "AQIDBA=="] {
            let node = node(bcs.to_string());
            let tx = transaction_summary_from_node(&node, TransactionDirection::In).unwrap();
            assert_eq!(tx.amount, None);
            assert_eq!(tx.fee, Some(2_368_800));
            assert_eq!(tx.epoch, 771);
        }
    }

    #[test]
    fn system_transaction_has_no_sender() {
        let mut node = node(transfer_bcs(1));
        node["sender"] = Value::Null;
        let tx = transaction_summary_from_node(&node, TransactionDirection::In).unwrap();
        assert_eq!(tx.sender, None);
    }

    #[test]
    fn rebate_above_cost_is_no_fee() {
        let mut node = node(String::new());
        node["effects"]["gasEffects"]["gasSummary"]["storageRebate"] = json!("9000000");
        let tx = transaction_summary_from_node(&node, TransactionDirection::Out).unwrap();
        assert_eq!(tx.fee, None);
    }
}
