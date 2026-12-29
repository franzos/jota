use std::collections::HashMap;
use std::sync::Arc;

use futures::{stream, StreamExt};
use iota_sdk::types::{Address, ObjectId, TransactionDigest};

use base64ct::{Base64, Encoding};
use iota_sdk::types::Transaction;

use crate::error::{Result, WalletError};
use crate::network::{
    CoinMeta, NetworkClient, NetworkStatus, NftSummary, StakedIotaSummary, TokenBalance,
    TransactionDetailsSummary, TransferResult, ValidatorSummary,
};
use crate::recipient::{Recipient, ResolvedRecipient};
use crate::signer::{SignedMessage, Signer};

const COIN_META_CACHE_LIMIT: usize = 256;

/// The public endpoints reject more than 15 concurrent connections per IP.
const METADATA_LOOKUPS: usize = 8;

pub struct WalletService {
    network: NetworkClient,
    signer: Arc<dyn Signer>,
    notarization_package: Option<ObjectId>,
    coin_meta_cache: tokio::sync::Mutex<HashMap<String, CoinMeta>>,
}

impl WalletService {
    pub fn new(network: NetworkClient, signer: Arc<dyn Signer>) -> Self {
        Self {
            network,
            signer,
            notarization_package: None,
            coin_meta_cache: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    pub fn with_notarization_package(mut self, package: Option<ObjectId>) -> Self {
        self.notarization_package = package;
        self
    }

    pub fn address(&self) -> &Address {
        self.signer.address()
    }

    pub fn network_name(&self) -> &str {
        self.network.network_name()
    }

    pub fn signer(&self) -> &Arc<dyn Signer> {
        &self.signer
    }

    pub fn network(&self) -> &NetworkClient {
        &self.network
    }

    pub async fn balance(&self) -> Result<u64> {
        Ok(self.network.balance(self.signer.address()).await?)
    }

    pub async fn send(&self, recipient: Address, amount: u64) -> Result<TransferResult> {
        Ok(self
            .network
            .send_iota(
                self.signer.as_ref(),
                self.signer.address(),
                recipient,
                amount,
            )
            .await?)
    }

    pub async fn sweep_all(&self, recipient: Address) -> Result<(TransferResult, u64)> {
        Ok(self
            .network
            .sweep_all(self.signer.as_ref(), self.signer.address(), recipient)
            .await?)
    }

    pub async fn stake(&self, validator: Address, amount: u64) -> Result<TransferResult> {
        Ok(self
            .network
            .stake_iota(
                self.signer.as_ref(),
                self.signer.address(),
                validator,
                amount,
            )
            .await?)
    }

    pub async fn unstake(&self, staked_object_id: ObjectId) -> Result<TransferResult> {
        Ok(self
            .network
            .unstake_iota(
                self.signer.as_ref(),
                self.signer.address(),
                staked_object_id,
            )
            .await?)
    }

    /// Browser faucet URL with the wallet address pre-filled (the faucet is captcha-gated).
    pub fn faucet_url(&self) -> Result<String> {
        Ok(self.network.faucet_url(self.signer.address())?)
    }

    pub async fn get_stakes(&self) -> Result<Vec<StakedIotaSummary>> {
        Ok(self.network.get_stakes(self.signer.address()).await?)
    }

    pub async fn get_validators(&self) -> Result<Vec<ValidatorSummary>> {
        Ok(self.network.get_validators().await?)
    }

    pub async fn get_token_balances(&self) -> Result<Vec<TokenBalance>> {
        Ok(self
            .network
            .get_token_balances(self.signer.address())
            .await?)
    }

    pub async fn get_nfts(&self) -> Result<Vec<NftSummary>> {
        Ok(self.network.get_nfts(self.signer.address()).await?)
    }

    pub async fn send_nft(
        &self,
        object_id: ObjectId,
        recipient: Address,
    ) -> Result<TransferResult> {
        Ok(self
            .network
            .send_nft(
                self.signer.as_ref(),
                self.signer.address(),
                object_id,
                recipient,
            )
            .await?)
    }

    pub async fn sync_transactions(&self, lookback_epochs: u64) -> Result<()> {
        Ok(self
            .network
            .sync_transactions(self.signer.address(), lookback_epochs)
            .await?)
    }

    pub async fn transaction_details(
        &self,
        digest: &TransactionDigest,
    ) -> Result<TransactionDetailsSummary> {
        Ok(self.network.transaction_details(digest).await?)
    }

    pub async fn status(&self) -> Result<NetworkStatus> {
        Ok(self.network.status().await?)
    }

    pub async fn resolve_recipient(&self, recipient: &Recipient) -> Result<ResolvedRecipient> {
        Ok(self.network.resolve_recipient(recipient).await?)
    }

    pub fn sign_message(&self, msg: &[u8]) -> Result<SignedMessage> {
        Ok(self.signer.sign_message(msg)?)
    }

    pub fn verify_address(&self) -> Result<()> {
        Ok(self.signer.verify_address()?)
    }

    pub fn reconnect_signer(&self) -> Result<()> {
        Ok(self.signer.reconnect()?)
    }

    pub fn notarization_package(&self) -> Option<ObjectId> {
        self.resolve_notarization_package()
    }

    /// Resolve the notarization package: explicit config > testnet default.
    fn resolve_notarization_package(&self) -> Option<ObjectId> {
        if self.notarization_package.is_some() {
            return self.notarization_package;
        }
        if self.network.network_name() == "testnet" {
            ObjectId::from_hex(crate::network::TESTNET_NOTARIZATION_PACKAGE).ok()
        } else {
            None
        }
    }

    pub async fn notarize(
        &self,
        message: &str,
        description: Option<&str>,
    ) -> Result<TransferResult> {
        let pkg = self.resolve_notarization_package().ok_or_else(|| {
            WalletError::InvalidState(
                "Notarization not configured. Set IOTA_NOTARIZATION_PKG_ID or use --notarization-package.".into(),
            )
        })?;
        Ok(self
            .network
            .notarize(
                self.signer.as_ref(),
                self.signer.address(),
                pkg,
                message,
                description,
            )
            .await?)
    }

    pub async fn default_iota_name(&self, address: &Address) -> Result<Option<String>> {
        Ok(self.network.default_iota_name(address).await?)
    }

    /// Resolve a token alias (e.g. "usdt") or full coin type to `CoinMeta`.
    /// Matches against the wallet's token balances, then fetches on-chain metadata.
    pub async fn resolve_coin_type(&self, alias: &str) -> Result<CoinMeta> {
        let key = alias.to_lowercase();

        // Check cache first
        {
            let cache = self.coin_meta_cache.lock().await;
            if let Some(meta) = cache.get(&key) {
                return Ok(meta.clone());
            }
        }

        // If it looks like a full coin type (contains "::"), try directly
        let coin_type = if alias.contains("::") {
            alias.to_string()
        } else {
            // Search wallet balances for a matching coin type
            let balances = self.get_token_balances().await?;
            let matches: Vec<_> = balances
                .iter()
                .filter(|b| {
                    let parts: Vec<&str> = b.coin_type.split("::").collect();
                    if let Some(name) = parts.last() {
                        name.to_lowercase() == key
                    } else {
                        false
                    }
                })
                .collect();
            match matches.len() {
                0 => {
                    return Err(WalletError::InvalidAmount(format!(
                        "No token matching '{alias}' found in wallet. Use 'tokens' to list available tokens."
                    )))
                }
                1 => matches[0].coin_type.clone(),
                _ => {
                    let types: Vec<&str> = matches.iter().map(|b| b.coin_type.as_str()).collect();
                    return Err(WalletError::InvalidAmount(format!(
                        "Multiple tokens match '{alias}': {}\nSpecify the full coin type instead.",
                        types.join(", ")
                    )));
                }
            }
        };

        let meta = self.network.coin_metadata(&coin_type).await?;

        // Cache under the normalized key (1 clone for the return value)
        {
            let mut cache = self.coin_meta_cache.lock().await;
            if cache.len() >= COIN_META_CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(key, meta.clone());
        }

        Ok(meta)
    }

    /// On-chain metadata for the tokens in `balances`, without those that have none.
    pub async fn token_metadata(&self, balances: &[TokenBalance]) -> Vec<CoinMeta> {
        let lookups: Vec<_> = balances
            .iter()
            .filter(|b| b.coin_type != "0x2::iota::IOTA")
            .map(|b| self.resolve_coin_type(&b.coin_type))
            .collect();
        stream::iter(lookups)
            .buffered(METADATA_LOOKUPS)
            .filter_map(|meta| async { meta.ok() })
            .collect()
            .await
    }

    /// Send a non-IOTA token to a recipient. Amount must be > 0; use
    /// `sweep_all_token` to transfer the entire balance.
    pub async fn send_token(
        &self,
        recipient: Address,
        coin_type: &str,
        amount: u64,
    ) -> Result<TransferResult> {
        if amount == 0 {
            return Err(WalletError::InvalidAmount(
                "Cannot send 0 tokens. Use sweep to transfer the entire balance.".into(),
            ));
        }
        Ok(self
            .network
            .send_token(
                self.signer.as_ref(),
                self.signer.address(),
                recipient,
                coin_type,
                amount,
            )
            .await?)
    }

    /// Sign a pre-built BCS transaction (base64-encoded).
    /// Returns the base64-encoded signature bytes.
    pub async fn sign_raw_transaction(&self, tx_b64: &str) -> Result<(String, String)> {
        let tx_bytes = Base64::decode_vec(tx_b64)
            .map_err(|e| WalletError::InvalidState(format!("Invalid base64 transaction: {e}")))?;
        let tx: Transaction = bcs::from_bytes(&tx_bytes)
            .map_err(|e| WalletError::InvalidState(format!("Invalid BCS transaction: {e}")))?;

        let objects = self.network.fetch_input_objects(&tx).await?;
        let sig = self.signer.sign_transaction(&tx, &objects)?;
        let sig_bytes = bcs::to_bytes(&sig).map_err(|e| {
            WalletError::InvalidState(format!("Failed to serialize signature: {e}"))
        })?;
        Ok((tx_b64.to_string(), Base64::encode_string(&sig_bytes)))
    }

    /// Sign and execute a pre-built BCS transaction (base64-encoded).
    pub async fn sign_and_execute_raw(&self, tx_b64: &str) -> Result<TransferResult> {
        let tx_bytes = Base64::decode_vec(tx_b64)
            .map_err(|e| WalletError::InvalidState(format!("Invalid base64 transaction: {e}")))?;
        let tx: Transaction = bcs::from_bytes(&tx_bytes)
            .map_err(|e| WalletError::InvalidState(format!("Invalid BCS transaction: {e}")))?;

        Ok(self
            .network
            .sign_and_execute(&tx, self.signer.as_ref())
            .await?)
    }

    /// Sweep all of a specific token to a recipient.
    pub async fn sweep_all_token(
        &self,
        recipient: Address,
        coin_type: &str,
    ) -> Result<(TransferResult, u128)> {
        // Get the total balance for this token
        let balances = self.get_token_balances().await?;
        let token_balance = balances
            .iter()
            .find(|b| b.coin_type == coin_type)
            .ok_or_else(|| {
                WalletError::InsufficientBalance(format!(
                    "No balance found for token type '{coin_type}'"
                ))
            })?;
        let total = token_balance.total_balance;
        if total == 0 {
            return Err(WalletError::InsufficientBalance(
                "Nothing to sweep — token balance is 0.".into(),
            ));
        }

        let result = self
            .network
            .send_token(
                self.signer.as_ref(),
                self.signer.address(),
                recipient,
                coin_type,
                // For sweep, we send all coins without specifying an amount (transfer all objects)
                0,
            )
            .await?;

        Ok((result, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::test_server::{serve, Reply, Step};
    use crate::signer::SoftwareSigner;
    use crate::wallet::Network;
    use iota_sdk::crypto::ed25519::Ed25519PrivateKey;
    use iota_sdk::types::{
        GasPayment, ObjectDigest, ObjectReference, ProgrammableTransaction, TransactionExpiration,
        TransactionKind, TransactionV1, Version,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn service(url: &str) -> WalletService {
        let network = NetworkClient::new_custom(url, true).unwrap();
        let signer = SoftwareSigner::new(Arc::new(Ed25519PrivateKey::random()));
        WalletService::new(network, Arc::new(signer))
    }

    #[tokio::test]
    async fn outdated_client_is_named_by_queries_and_builds() {
        let service = service(&serve(|_| Reply::outdated_client()).await);
        let expected = "This version of jota is too old for this network. Update jota.";

        let balance = service.balance().await.unwrap_err();
        assert_eq!(balance.to_string(), expected);
        let raw_query = service.get_stakes().await.unwrap_err();
        assert_eq!(raw_query.to_string(), expected);
        let build = service.send(Address::ZERO, 1).await.err().unwrap();
        assert_eq!(build.to_string(), expected);
    }

    fn unsigned_transfer(sender: Address) -> Transaction {
        Transaction::V1(TransactionV1 {
            kind: TransactionKind::Programmable(ProgrammableTransaction {
                inputs: vec![],
                commands: vec![],
            }),
            sender,
            gas_payment: GasPayment {
                objects: vec![ObjectReference::new(
                    ObjectId::ZERO,
                    Version::from(1),
                    ObjectDigest::new([0; 32]),
                )],
                owner: sender,
                price: 1000,
                budget: 1000,
            },
            expiration: TransactionExpiration::None,
        })
    }

    #[tokio::test]
    async fn every_submission_error_is_an_unknown_outcome() {
        let hang = || Reply {
            delay: Duration::from_secs(60),
            ..Reply::json(json!({}))
        };
        let bad_gateway = || Reply {
            status: 502,
            ..Reply::json(json!({}))
        };
        let graphql_error = || Reply::json(json!({ "errors": [{ "message": "indexing failed" }] }));
        let causes = ["request error", "502", "indexing failed", "newer IOTA SDK"];
        let replies = [hang, bad_gateway, graphql_error, Reply::outdated_client];

        for (cause, reply) in causes.into_iter().zip(replies) {
            let signer = SoftwareSigner::new(Arc::new(Ed25519PrivateKey::random()));
            let tx = unsigned_transfer(*signer.address());
            let digest = tx.digest();
            let url = serve(move |request| match Step::of(request) {
                Step::Submit => reply(),
                step => step.succeed(digest),
            })
            .await;
            let network =
                NetworkClient::connect(&url, Network::Custom, Duration::from_millis(500)).unwrap();
            let service = WalletService::new(network, Arc::new(signer));

            let tx = Base64::encode_string(&bcs::to_bytes(&tx).unwrap());
            let err = service.sign_and_execute_raw(&tx).await.err().unwrap();
            let text = err.to_string();
            assert!(
                text.starts_with(&format!(
                    "Transaction {digest} was submitted, but its outcome is unknown: "
                )),
                "{text}"
            );
            assert!(text.contains(cause), "{text}");
            assert!(
                text.ends_with(". Check it in the explorer before sending again."),
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn transaction_without_gas_is_not_submitted() {
        let signer = SoftwareSigner::new(Arc::new(Ed25519PrivateKey::random()));
        let Transaction::V1(mut tx) = unsigned_transfer(*signer.address()) else {
            unreachable!()
        };
        tx.gas_payment.objects.clear();
        let url = serve(|request| panic!("unexpected request {request}")).await;
        let network = NetworkClient::new_custom(&url, true).unwrap();
        let service = WalletService::new(network, Arc::new(signer));

        let tx = Base64::encode_string(&bcs::to_bytes(&Transaction::V1(tx)).unwrap());
        let err = service.sign_and_execute_raw(&tx).await.err().unwrap();
        assert!(
            matches!(err, WalletError::InsufficientBalance(_)),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn failed_wait_does_not_change_the_result() {
        let signer = SoftwareSigner::new(Arc::new(Ed25519PrivateKey::random()));
        let tx = unsigned_transfer(*signer.address());
        let digest = tx.digest();
        let waited = Arc::new(AtomicBool::new(false));
        let seen = waited.clone();
        let url = serve(move |request| match Step::of(request) {
            Step::Finality => {
                seen.store(true, Ordering::Relaxed);
                Reply {
                    status: 502,
                    ..Reply::json(json!({}))
                }
            }
            step => step.succeed(digest),
        })
        .await;
        let network = NetworkClient::new_custom(&url, true).unwrap();
        let service = WalletService::new(network, Arc::new(signer));

        let tx = Base64::encode_string(&bcs::to_bytes(&tx).unwrap());
        let result = service.sign_and_execute_raw(&tx).await.unwrap();
        assert_eq!(result.digest, digest.to_string());
        assert_eq!(result.net_gas_usage, 1200);
        assert!(waited.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn other_errors_keep_their_context_and_cause() {
        let service = service(
            &serve(|_| Reply {
                status: 502,
                ..Reply::json(json!({}))
            })
            .await,
        );
        let WalletError::Other(balance) = service.balance().await.unwrap_err() else {
            panic!("expected WalletError::Other");
        };
        assert_eq!(balance.to_string(), "Failed to query balance");
        assert!(format!("{balance:#}").contains("502"), "{balance:#}");
    }
}
