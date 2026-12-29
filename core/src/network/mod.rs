/// Thin wrapper around the SDK's GraphQL client for network operations.
mod history;
mod names;
mod nfts;
mod notarize;
mod staking;
#[cfg(test)]
pub(crate) mod test_server;
pub(crate) mod transfer;
mod types;

pub use notarize::TESTNET_NOTARIZATION_PACKAGE;
pub use types::*;

use std::time::Duration;

use anyhow::{bail, Context, Result};
use iota_sdk::graphql_client::GraphQLClient;
use iota_sdk::types::{Address, StructTag};

use crate::error::sdk_error;
use crate::wallet::{Network, NetworkConfig};

/// Longer than the 74 s the server allows itself for a submission.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

pub struct NetworkClient {
    pub(super) client: GraphQLClient,
    pub(super) network: Network,
    pub(super) node_url: String,
}

/// Reject non-HTTPS node URLs unless `allow_insecure` is set.
/// HTTP is always rejected on mainnet regardless of `allow_insecure` — the risk
/// of MITM interception stealing funds is too high.
fn validate_node_url(url: &str, allow_insecure: bool, network: Network) -> Result<()> {
    if url.starts_with("https://") {
        return Ok(());
    }
    if url.starts_with("http://") {
        if matches!(network, Network::Mainnet) {
            bail!("Refusing to connect over plain HTTP on mainnet. This protects your funds from interception.");
        }
        if allow_insecure {
            return Ok(());
        }
        bail!("Refusing to connect over plain HTTP: {url}\nUse --insecure to allow unencrypted connections.");
    }
    bail!("Invalid node URL scheme: {url}\nExpected an https:// URL.");
}

impl NetworkClient {
    /// Public accessor for the underlying GraphQL client.
    pub fn client(&self) -> &GraphQLClient {
        &self.client
    }

    /// Execute a GraphQL query from a JSON value, returning the `data` field.
    async fn execute_query(
        &self,
        query: serde_json::Value,
        error_context: &'static str,
    ) -> Result<serde_json::Value> {
        self.client
            .run_query_from_json(
                query
                    .as_object()
                    .ok_or_else(|| anyhow::anyhow!("Expected JSON object for GraphQL query"))?
                    .clone(),
            )
            .await
            .map_err(|e| sdk_error(e, error_context))
    }

    /// All nodes of one of an address's connections, such as `balances`.
    async fn query_all_nodes(
        &self,
        address: &Address,
        connection: &str,
        fields: &str,
        error_context: &'static str,
    ) -> Result<Vec<serde_json::Value>> {
        let query = format!(
            "query ($owner: IotaAddress!, $after: String) {{ \
                address(address: $owner) {{ \
                    {connection}(first: 50, after: $after) {{ \
                        pageInfo {{ hasNextPage endCursor }} \
                        nodes {{ {fields} }} \
                    }} \
                }} \
            }}"
        );
        let mut all = Vec::new();
        let mut after = serde_json::Value::Null;
        loop {
            let request = serde_json::json!({
                "query": query,
                "variables": { "owner": address.to_string(), "after": after },
            });
            let mut data = self.execute_query(request, error_context).await?;
            let page = &mut data["address"][connection];
            if let serde_json::Value::Array(nodes) = page["nodes"].take() {
                all.extend(nodes);
            }
            if page["pageInfo"]["hasNextPage"] != true {
                return Ok(all);
            }
            let next = page["pageInfo"]["endCursor"].take();
            if next.is_null() || next == after {
                bail!("{error_context}: the server repeats a page");
            }
            after = next;
        }
    }

    pub fn network_name(&self) -> &'static str {
        match self.network {
            Network::Testnet => "testnet",
            Network::Mainnet => "mainnet",
            Network::Devnet => "devnet",
            Network::Custom => "custom",
        }
    }

    pub fn new(config: &NetworkConfig, allow_insecure: bool) -> Result<Self> {
        let node_url = match &config.network {
            Network::Testnet => "https://graphql.testnet.iota.cafe",
            Network::Mainnet => "https://graphql.mainnet.iota.cafe",
            Network::Devnet => "https://graphql.devnet.iota.cafe",
            Network::Custom => {
                let url = config
                    .custom_url
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Custom network requires a node URL"))?;
                validate_node_url(url, allow_insecure, config.network)?;
                url
            }
        };
        Self::connect(node_url, config.network, REQUEST_TIMEOUT)
    }

    /// Create a client pointed at an arbitrary GraphQL endpoint.
    pub fn new_custom(url: &str, allow_insecure: bool) -> Result<Self> {
        validate_node_url(url, allow_insecure, Network::Custom)?;
        Self::connect(url, Network::Custom, REQUEST_TIMEOUT)
    }

    pub(crate) fn connect(url: &str, network: Network, timeout: Duration) -> Result<Self> {
        let client = GraphQLClient::builder(url)
            .timeout(timeout)
            .build()
            .map_err(|e| sdk_error(e, "Failed to create network client"))?;
        Ok(Self {
            client,
            network,
            node_url: url.to_string(),
        })
    }

    /// Query the IOTA balance for an address (in nanos).
    pub async fn balance(&self, address: &Address) -> Result<u64> {
        let balance = self
            .client
            .balance(*address)
            .await
            .map_err(|e| sdk_error(e, "Failed to query balance"))?;
        Ok(balance.unwrap_or(0))
    }

    /// Web faucet URL with the address pre-filled (testnet/devnet only).
    ///
    /// The faucet is captcha-gated (Cloudflare Turnstile), so it has to be opened in a
    /// browser; see [`Network::faucet_url`].
    pub fn faucet_url(&self, address: &Address) -> Result<String> {
        self.network
            .faucet_url(address)
            .ok_or_else(|| match self.network {
                Network::Mainnet => anyhow::anyhow!("Faucet is not available on mainnet"),
                _ => anyhow::anyhow!(
                    "Faucet is not available for custom networks. Use --testnet or --devnet."
                ),
            })
    }

    /// Query all coin type balances for an address.
    pub async fn get_token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        let nodes = self
            .query_all_nodes(
                address,
                "balances",
                "coinType { repr } coinObjectCount totalBalance",
                "Failed to query token balances",
            )
            .await?;

        let mut balances = Vec::new();
        for node in &nodes {
            let coin_type = node
                .get("coinType")
                .and_then(|v| v.get("repr"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let coin_object_count = node
                .get("coinObjectCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let total_balance = node
                .get("totalBalance")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u128>().ok())
                .unwrap_or(0);

            balances.push(TokenBalance {
                coin_type,
                coin_object_count,
                total_balance,
            });
        }

        Ok(balances)
    }

    /// Query coin metadata for a given coin type string (e.g. "0x2::iota::IOTA").
    pub async fn coin_metadata(&self, coin_type: &str) -> Result<CoinMeta> {
        let struct_tag: StructTag = coin_type
            .parse()
            .with_context(|| format!("Invalid coin type '{coin_type}'"))?;
        let meta = self
            .client
            .coin_metadata(struct_tag)
            .await
            .map_err(|e| sdk_error(e, "Failed to query coin metadata"))?
            .ok_or_else(|| anyhow::anyhow!("No metadata found for coin type '{coin_type}'"))?;

        let decimals = meta.decimals.unwrap_or(0);
        if decimals > 38 {
            bail!("Unsupported decimals value ({decimals}) for coin type '{coin_type}'. Maximum supported is 38.");
        }

        Ok(CoinMeta {
            coin_type: coin_type.to_string(),
            symbol: meta.symbol.unwrap_or_default(),
            decimals: decimals as u8,
            name: meta.name.unwrap_or_default(),
        })
    }

    /// Query network status: current epoch, gas price, and node URL.
    pub async fn status(&self) -> Result<NetworkStatus> {
        let epoch = self
            .client
            .epoch()
            .await
            .map_err(|e| sdk_error(e, "Failed to query epoch"))?
            .context("No epoch data available")?;

        let epoch_id = epoch.epoch_id;
        let reference_gas_price = epoch
            .reference_gas_price
            .and_then(|b| u64::try_from(b).ok())
            .unwrap_or(0);
        let node_url = self.node_url.clone();

        Ok(NetworkStatus {
            epoch: epoch_id,
            reference_gas_price,
            network: self.network,
            node_url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{serve, Reply};
    use super::*;

    fn balances_page(symbols: &[&str], next: Option<&str>) -> Reply {
        let nodes: Vec<_> = symbols
            .iter()
            .map(|s| {
                serde_json::json!({
                    "coinType": { "repr": format!("0x1::t::{s}") },
                    "coinObjectCount": 1,
                    "totalBalance": "5",
                })
            })
            .collect();
        Reply::json(serde_json::json!({ "data": { "address": { "balances": {
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
            "nodes": nodes,
        }}}}))
    }

    #[tokio::test]
    async fn token_balances_follow_every_page() {
        let url = serve(|request| match request["variables"]["after"].as_str() {
            None => balances_page(&["A", "B"], Some("one")),
            Some("one") => balances_page(&["C"], Some("two")),
            _ => balances_page(&["D"], None),
        })
        .await;
        let network = NetworkClient::new_custom(&url, true).unwrap();
        let types: Vec<_> = network
            .get_token_balances(&Address::ZERO)
            .await
            .unwrap()
            .into_iter()
            .map(|b| b.coin_type)
            .collect();
        assert_eq!(types, ["0x1::t::A", "0x1::t::B", "0x1::t::C", "0x1::t::D"]);
    }

    #[tokio::test]
    async fn repeated_or_missing_cursor_is_an_error() {
        for cursor in [Some("same"), None] {
            let url = serve(move |_| {
                Reply::json(serde_json::json!({ "data": { "address": { "balances": {
                    "pageInfo": { "hasNextPage": true, "endCursor": cursor },
                    "nodes": [],
                }}}}))
            })
            .await;
            let network = NetworkClient::new_custom(&url, true).unwrap();
            let err = network
                .get_token_balances(&Address::ZERO)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("repeats a page"), "{err}");
        }
    }

    #[test]
    fn custom_network_without_url_fails() {
        let config = NetworkConfig {
            network: Network::Custom,
            custom_url: None,
        };

        let result = NetworkClient::new(&config, false);
        assert!(result.is_err(), "Custom network without URL should fail");
        let err = result.err().expect("already checked is_err").to_string();
        assert!(
            err.contains("Custom network requires a node URL"),
            "error should mention missing URL, got: {err}"
        );
    }

    #[test]
    fn rejects_http_url_without_insecure() {
        let config = NetworkConfig {
            network: Network::Custom,
            custom_url: Some("http://localhost:9125/graphql".to_string()),
        };
        let err = NetworkClient::new(&config, false)
            .err()
            .expect("should fail");
        assert!(err.to_string().contains("--insecure"));
    }

    #[test]
    fn accepts_http_url_with_insecure() {
        let config = NetworkConfig {
            network: Network::Custom,
            custom_url: Some("http://localhost:9125/graphql".to_string()),
        };
        // Should pass URL validation (may fail on connection, which is fine)
        if let Err(e) = NetworkClient::new(&config, true) {
            assert!(
                !e.to_string().contains("--insecure"),
                "should not reject due to HTTP scheme when --insecure is set"
            );
        }
    }

    #[test]
    fn rejects_http_on_mainnet_even_with_insecure() {
        let err = validate_node_url("http://evil.com/graphql", true, Network::Mainnet)
            .expect_err("should reject HTTP on mainnet");
        assert!(
            err.to_string()
                .contains("Refusing to connect over plain HTTP on mainnet"),
            "error should mention mainnet protection, got: {err}"
        );
    }

    #[test]
    fn rejects_invalid_url_scheme() {
        let config = NetworkConfig {
            network: Network::Custom,
            custom_url: Some("ftp://example.com/graphql".to_string()),
        };
        let err = NetworkClient::new(&config, false)
            .err()
            .expect("should fail");
        assert!(err.to_string().contains("Invalid node URL scheme"));
    }
}
