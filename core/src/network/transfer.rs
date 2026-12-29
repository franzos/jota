use std::collections::HashMap;

use anyhow::{bail, Context, Result};
use iota_sdk::graphql_client::pagination::PaginationFilter;
use iota_sdk::graphql_client::{GraphQLError, WaitForTransaction};
use iota_sdk::transaction_builder::unresolved::Argument as UnresolvedArg;
use iota_sdk::transaction_builder::TransactionBuilder;
use iota_sdk::types::{
    Address, Argument, Command as TxCommand, Input, Object, ObjectId, ObjectReference, StructTag,
    Transaction, TransactionEffects, TransactionKind, UserSignature,
};

use super::types::TransferResult;
use super::NetworkClient;
use crate::error::{sdk_error, WalletError};
use crate::signer::Signer;

/// 50 keys exceed the server's 5000-byte query limit.
const OBJECTS_PER_QUERY: usize = 32;

impl NetworkClient {
    /// Fetch the gas coins and the owned or receiving inputs of a transaction, for hardware
    /// clear signing. Objects the server doesn't return are left out.
    pub async fn fetch_input_objects(&self, tx: &Transaction) -> Result<Vec<Object>> {
        let v1 = tx.as_opt_v1().context("Unsupported transaction version")?;
        let inputs = v1
            .kind
            .as_opt_programmable()
            .map(|ptb| ptb.inputs.as_slice())
            .unwrap_or_default();
        let references: Vec<&ObjectReference> = v1
            .gas_payment
            .objects
            .iter()
            .chain(inputs.iter().filter_map(|input| match input {
                Input::ImmutableOrOwned(r) | Input::Receiving(r) => Some(r),
                _ => None,
            }))
            .collect();

        let mut objects = Vec::with_capacity(references.len());
        for chunk in references.chunks(OBJECTS_PER_QUERY) {
            objects.extend(self.fetch_objects(chunk).await?);
        }
        Ok(objects)
    }

    async fn fetch_objects(&self, references: &[&ObjectReference]) -> Result<Vec<Object>> {
        let keys: Vec<_> = references
            .iter()
            .map(|r| {
                serde_json::json!({
                    "objectId": r.object_id().to_string(),
                    "version": r.version().as_u64(),
                })
            })
            .collect();
        let query = serde_json::json!({
            "query": "query($keys:[ObjectKey!]!){objects(first:50,filter:{objectKeys:$keys}){nodes{bcs}}}",
            "variables": { "keys": keys },
        });
        let data = self
            .execute_query(query, "Failed to fetch input objects for signing")
            .await?;

        let mut found = HashMap::new();
        for node in data["objects"]["nodes"].as_array().into_iter().flatten() {
            let bcs = node["bcs"].as_str().context("Object without BCS")?;
            let object = Object::from_base64(bcs).context("Failed to decode input object")?;
            found.insert(object.id(), object);
        }
        Ok(references
            .iter()
            .filter_map(|r| found.remove(r.object_id()))
            .collect())
    }

    /// Dry-run, sign, and execute a built transaction.
    pub async fn sign_and_execute(
        &self,
        tx: &Transaction,
        signer: &dyn Signer,
    ) -> Result<TransferResult> {
        // The builder and the dry run accept this, only the submission doesn't.
        if tx
            .as_opt_v1()
            .is_some_and(|v1| v1.gas_payment.objects.is_empty())
        {
            return Err(WalletError::InsufficientBalance("No IOTA to pay for gas.".into()).into());
        }
        let dry_run = self
            .client
            .dry_run_transaction(tx)
            .await
            .map_err(|e| sdk_error(e, "Dry run failed"))?;
        if let Some(err) = dry_run.error {
            bail!("Transaction would fail: {err}");
        }

        let objects = self.fetch_input_objects(tx).await?;
        let signature = signer.sign_transaction(tx, &objects)?;

        let effects = self.execute(signature, tx).await?;
        let effects = effects.as_v1();
        if let Some(error) = effects.status.error() {
            bail!(
                "Transaction failed: {error:?} (digest: {})",
                effects.transaction_digest
            );
        }
        Ok(TransferResult::from(effects))
    }

    /// Submit a signed transaction and wait until it's final.
    pub(crate) async fn execute(
        &self,
        signature: UserSignature,
        tx: &Transaction,
    ) -> Result<TransactionEffects> {
        let digest = tx.digest();
        // The server reports failures after the execution the same way as rejections.
        let effects = self
            .client
            .execute_transaction(&[signature], tx)
            .await
            .map_err(|e| WalletError::OutcomeUnknown {
                digest: digest.to_string(),
                cause: match e {
                    GraphQLError::Http { response } => format!("HTTP {}", response.status()),
                    e => e.to_string(),
                },
            })?;
        // The effects decide the result, a failed wait doesn't change it.
        let _ = self
            .client
            .wait_for_transaction(digest, WaitForTransaction::Finalized)
            .await;
        Ok(effects)
    }

    /// Send IOTA from the signer's address to a recipient.
    /// Amount is in nanos (1 IOTA = 1_000_000_000 nanos).
    pub async fn send_iota(
        &self,
        signer: &dyn Signer,
        sender: &Address,
        recipient: Address,
        amount: u64,
    ) -> Result<TransferResult> {
        let mut builder = TransactionBuilder::new(*sender).with_client(&self.client);
        builder.send_iota(recipient, amount);
        let tx = builder
            .finish()
            .await
            .map_err(|e| sdk_error(e, "Failed to build transaction"))?;
        self.sign_and_execute(&tx, signer).await
    }

    /// Sweep the entire balance to a recipient address by transferring the gas
    /// coin directly. The network deducts gas from it; the recipient gets the
    /// rest. No dust remains with the sender.
    pub async fn sweep_all(
        &self,
        signer: &dyn Signer,
        sender: &Address,
        recipient: Address,
    ) -> Result<(TransferResult, u64)> {
        let balance = self.balance(sender).await?;
        if balance == 0 {
            bail!("Nothing to sweep — balance is 0.");
        }

        // Transfer the gas coin itself — the network deducts gas from it
        // and the recipient receives the remainder.
        let mut builder = TransactionBuilder::new(*sender).with_client(&self.client);
        builder.transfer_objects(recipient, [UnresolvedArg::Gas]);
        let tx = builder
            .finish()
            .await
            .map_err(|e| sdk_error(e, "Failed to build sweep transaction"))?;

        let result = self.sign_and_execute(&tx, signer).await?;
        // net_gas_usage is signed: positive = gas consumed, negative = rebate.
        // Recipient gets balance minus gas consumed (or plus rebate).
        let amount = if result.net_gas_usage > 0 {
            balance.saturating_sub(result.net_gas_usage.unsigned_abs())
        } else {
            balance.saturating_add(result.net_gas_usage.unsigned_abs())
        };

        Ok((result, amount))
    }

    /// Send a non-IOTA token. When `amount` is 0, transfers all coin objects
    /// (sweep). Otherwise merges coins and splits the requested amount.
    pub async fn send_token(
        &self,
        signer: &dyn Signer,
        sender: &Address,
        recipient: Address,
        coin_type: &str,
        amount: u64,
    ) -> Result<TransferResult> {
        let tx = self
            .build_token_transfer(sender, recipient, coin_type, amount)
            .await?;
        self.sign_and_execute(&tx, signer).await
    }

    /// Build the transaction of [`Self::send_token`] without signing it.
    pub async fn build_token_transfer(
        &self,
        sender: &Address,
        recipient: Address,
        coin_type: &str,
        amount: u64,
    ) -> Result<Transaction> {
        let struct_tag: StructTag = coin_type
            .parse()
            .with_context(|| format!("Invalid coin type '{coin_type}'"))?;

        // Collect all coin ObjectIds for this type
        let mut coin_ids: Vec<ObjectId> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = self
                .client
                .coins(*sender)
                .coin_type(struct_tag.clone())
                .pagination(PaginationFilter {
                    cursor: cursor.clone(),
                    ..Default::default()
                })
                .await
                .map_err(|e| sdk_error(e, "Failed to query token coins"))?;
            coin_ids.extend(page.data().iter().map(|c| *c.id()));
            if !page.page_info().has_next_page {
                break;
            }
            cursor = page.page_info().end_cursor.clone();
        }

        if coin_ids.is_empty() {
            bail!("No {coin_type} coins found in wallet.");
        }

        let mut builder = TransactionBuilder::new(*sender).with_client(&self.client);
        if amount == 0 {
            // Sweep — transfer all coins without splitting
            builder.send_coins::<_, u64>(coin_ids, recipient, None);
        } else {
            builder.send_coins(coin_ids, recipient, amount);
        }

        builder
            .finish()
            .await
            .map_err(|e| sdk_error(e, "Failed to build token transfer transaction"))
    }
}

/// Best-effort extraction of the transfer amount from a ProgrammableTransaction.
/// Works for standard SplitCoins-based IOTA transfers built by the SDK.
pub fn extract_transfer_amount(kind: &TransactionKind) -> Option<u64> {
    let ptb = kind.as_opt_programmable()?;
    for cmd in &ptb.commands {
        if let TxCommand::SplitCoins(split) = cmd {
            // Sum all split amounts (typically just one for simple transfers)
            let mut total: u64 = 0;
            for arg in &split.amounts {
                if let Argument::Input(idx) = arg {
                    if let Some(Input::Pure(value)) = ptb.inputs.get(*idx as usize) {
                        if value.len() == 8 {
                            let nanos = u64::from_le_bytes(value[..8].try_into().ok()?);
                            total = total.checked_add(nanos)?;
                        }
                    }
                }
            }
            if total > 0 {
                return Some(total);
            }
        }
    }
    None
}

/// Best-effort extraction of the transfer recipient from a ProgrammableTransaction.
/// Looks for TransferObjects commands with a pure address argument.
pub fn extract_transfer_recipient(kind: &TransactionKind) -> Option<String> {
    let ptb = kind.as_opt_programmable()?;
    for cmd in &ptb.commands {
        if let TxCommand::TransferObjects(transfer) = cmd {
            if let Argument::Input(idx) = &transfer.address {
                if let Some(Input::Pure(value)) = ptb.inputs.get(*idx as usize) {
                    if value.len() == 32 {
                        let addr = Address::new({
                            let mut arr = [0u8; 32];
                            arr.copy_from_slice(value);
                            arr
                        });
                        return Some(addr.to_string());
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::test_server::{serve, Reply};
    use iota_sdk::types::{
        GasPayment, MoveObjectType, MoveStruct, ObjectData, ObjectDigest, Owner,
        ProgrammableTransaction, SharedObjectReference, TransactionDigest, TransactionExpiration,
        TransactionV1, Version,
    };
    use std::sync::{Arc, Mutex};

    fn id(n: u8) -> ObjectId {
        ObjectId::new([n; 32])
    }

    fn reference(n: u8) -> ObjectReference {
        ObjectReference::new(
            id(n),
            Version::from(u64::from(n)),
            ObjectDigest::new([0; 32]),
        )
    }

    fn gas_coin(n: u8) -> Object {
        let mut contents = vec![n; 32];
        contents.extend(1u64.to_le_bytes());
        let coin = MoveStruct::new(
            MoveObjectType::new(StructTag::new_gas_coin()),
            Version::from(u64::from(n)),
            contents,
        );
        Object::new(
            ObjectData::Struct(coin.unwrap()),
            Owner::Address(Address::ZERO),
            TransactionDigest::new([0; 32]),
            0,
        )
    }

    fn transaction(gas: impl Iterator<Item = u8>, inputs: Vec<Input>) -> Transaction {
        Transaction::V1(TransactionV1 {
            kind: TransactionKind::Programmable(ProgrammableTransaction {
                inputs,
                commands: vec![],
            }),
            sender: Address::ZERO,
            gas_payment: GasPayment {
                objects: gas.map(reference).collect(),
                owner: Address::ZERO,
                price: 1000,
                budget: 1000,
            },
            expiration: TransactionExpiration::None,
        })
    }

    #[tokio::test]
    async fn input_objects_come_in_transaction_order_without_shared_ones() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        // Answers in reverse order and doesn't know object 3.
        let url = serve(move |request| {
            let keys = request["variables"]["keys"].as_array().unwrap();
            log.lock().unwrap().push(keys.len());
            let nodes: Vec<_> = keys
                .iter()
                .rev()
                .map(|key| key["version"].as_u64().unwrap() as u8)
                .filter(|&n| n != 3)
                .map(|n| serde_json::json!({ "bcs": gas_coin(n).to_base64() }))
                .collect();
            Reply::json(serde_json::json!({ "data": { "objects": { "nodes": nodes } } }))
        })
        .await;
        let network = NetworkClient::new_custom(&url, true).unwrap();

        let tx = transaction(
            1..=40,
            vec![
                Input::Pure(vec![1]),
                Input::ImmutableOrOwned(reference(60)),
                Input::Shared(SharedObjectReference::new(id(5), Version::from(1), true)),
                Input::Receiving(reference(50)),
            ],
        );
        let ids: Vec<_> = network
            .fetch_input_objects(&tx)
            .await
            .unwrap()
            .iter()
            .map(Object::id)
            .collect();
        let expected: Vec<_> = (1..=40)
            .filter(|&n| n != 3)
            .chain([60, 50])
            .map(id)
            .collect();
        assert_eq!(ids, expected);
        assert_eq!(*requests.lock().unwrap(), [32, 10]);

        let nothing = network
            .fetch_input_objects(&transaction(0..0, vec![]))
            .await
            .unwrap();
        assert!(nothing.is_empty());
        assert_eq!(requests.lock().unwrap().len(), 2);
    }
}
