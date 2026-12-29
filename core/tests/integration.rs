/// Integration tests.
/// Offline tests run by default. Network tests require: cargo test -- --ignored
use jota_core::cache::TransactionCache;
use jota_core::commands::Command;
use jota_core::network::{
    NetworkClient, TransactionDirection, TransactionFilter, TransactionSummary,
};
use jota_core::wallet::{Network, NetworkConfig, Wallet};
use std::sync::Arc;
use std::time::Duration;

fn testnet_config() -> NetworkConfig {
    NetworkConfig {
        network: Network::Testnet,
        custom_url: None,
    }
}

fn devnet_config() -> NetworkConfig {
    NetworkConfig {
        network: Network::Devnet,
        custom_url: None,
    }
}

/// Brief pause to let the indexer catch up after a transaction.
async fn wait_for_indexer() {
    tokio::time::sleep(Duration::from_secs(3)).await;
}

/// Fund a freshly created test wallet from a pre-funded source wallet.
///
/// The faucet is captcha-gated (Cloudflare Turnstile), so tests can no longer self-fund.
/// They instead transfer from a pre-funded devnet wallet whose 24-word mnemonic is supplied
/// via `JOTA_TEST_MNEMONIC`. Returns `false` when unset; the caller should then skip.
async fn fund(
    network: &NetworkClient,
    config: &NetworkConfig,
    recipient: &iota_sdk::types::Address,
    amount: u64,
) -> bool {
    let Ok(mnemonic) = std::env::var("JOTA_TEST_MNEMONIC") else {
        eprintln!("skipping: set JOTA_TEST_MNEMONIC to a funded devnet wallet to run this test");
        return false;
    };
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let funder = Wallet::recover_from_mnemonic(
        dir.path().join("funder.wallet"),
        b"funder",
        &mnemonic,
        config.clone(),
    )
    .expect("failed to recover funder wallet");
    network
        .send_iota(
            &funder.signer().unwrap(),
            funder.address(),
            *recipient,
            amount,
        )
        .await
        .expect("funding transfer failed");
    wait_for_indexer().await;
    true
}

#[tokio::test]
#[ignore]
async fn testnet_query_balance() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = dir.path().join("balance-test.wallet");
    let password = b"integration-test";
    let config = testnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create testnet client");
    let wallet = Wallet::create_new(path, password, config).expect("failed to create wallet");

    // A fresh wallet should have zero balance
    let balance = network
        .balance(wallet.address())
        .await
        .expect("failed to query balance");
    assert_eq!(balance, 0, "fresh wallet should have 0 balance");
}

#[tokio::test]
#[ignore]
async fn testnet_query_transactions_empty() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = dir.path().join("txs-test.wallet");
    let password = b"integration-test";
    let config = testnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create testnet client");
    let wallet = Wallet::create_new(path, password, config).expect("failed to create wallet");

    let txs = network
        .transactions(wallet.address(), TransactionFilter::All)
        .await
        .expect("failed to query transactions");
    assert!(txs.is_empty(), "fresh wallet should have no transactions");
}

#[tokio::test]
#[ignore]
async fn devnet_send_iota() {
    let sender_dir = tempfile::tempdir().expect("failed to create temp dir");
    let recipient_dir = tempfile::tempdir().expect("failed to create temp dir");
    let sender_path = sender_dir.path().join("sender.wallet");
    let recipient_path = recipient_dir.path().join("recipient.wallet");
    let password = b"integration-test";
    let config = devnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create devnet client");
    let sender = Wallet::create_new(sender_path, password, config.clone())
        .expect("failed to create sender wallet");
    let recipient = Wallet::create_new(recipient_path, password, config.clone())
        .expect("failed to create recipient wallet");

    if !fund(&network, &config, sender.address(), 1_000_000_000).await {
        return;
    }

    // Send 0.1 IOTA (100_000_000 nanos)
    let amount = 100_000_000u64;
    let result = network
        .send_iota(
            &sender.signer().unwrap(),
            sender.address(),
            *recipient.address(),
            amount,
        )
        .await
        .expect("send_iota failed");

    assert!(
        !result.digest.is_empty(),
        "transaction digest should not be empty"
    );
    eprintln!("send_iota digest: {}", result.digest);

    wait_for_indexer().await;

    // Recipient should have received tokens
    let recipient_balance = network
        .balance(recipient.address())
        .await
        .expect("failed to query recipient balance");
    assert!(
        recipient_balance >= amount,
        "recipient balance should be >= {amount}, got {recipient_balance}"
    );
}

#[tokio::test]
#[ignore]
async fn testnet_client_creation() {
    // Verify we can create clients for each network type
    let testnet = NetworkClient::new(&testnet_config(), false);
    assert!(testnet.is_ok(), "testnet client creation should succeed");

    let devnet = NetworkClient::new(&devnet_config(), false);
    assert!(devnet.is_ok(), "devnet client creation should succeed");

    let mainnet = NetworkClient::new(
        &NetworkConfig {
            network: Network::Mainnet,
            custom_url: None,
        },
        false,
    );
    assert!(mainnet.is_ok(), "mainnet client creation should succeed");

    // Custom without URL should fail
    let custom_no_url = NetworkClient::new(
        &NetworkConfig {
            network: Network::Custom,
            custom_url: None,
        },
        false,
    );
    assert!(custom_no_url.is_err(), "custom without URL should fail");
}

#[tokio::test]
#[ignore]
async fn wallet_create_recover_open_roundtrip() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path1 = dir.path().join("roundtrip-original.wallet");
    let path2 = dir.path().join("roundtrip-recovered.wallet");
    let password = b"roundtrip-test";

    // Create new wallet
    let wallet1 = Wallet::create_new(path1.clone(), password, testnet_config())
        .expect("failed to create wallet");
    let mnemonic = wallet1.mnemonic().unwrap().to_string();
    let address1 = *wallet1.address();

    // Open the same wallet from disk
    let wallet2 = Wallet::open(&path1, password).expect("failed to open wallet");
    assert_eq!(
        *wallet2.address(),
        address1,
        "reopened wallet should have same address"
    );
    assert_eq!(
        wallet2.mnemonic().unwrap(),
        mnemonic,
        "reopened wallet should have same mnemonic"
    );

    // Recover from mnemonic to a different file
    let wallet3 = Wallet::recover_from_mnemonic(path2, password, &mnemonic, testnet_config())
        .expect("failed to recover wallet");
    assert_eq!(
        *wallet3.address(),
        address1,
        "recovered wallet should have same address"
    );
}

// --- New integration tests ---

#[tokio::test]
#[ignore]
async fn devnet_send_insufficient_balance() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let sender_path = dir.path().join("insufficient-sender.wallet");
    let password = b"integration-test";
    let config = devnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create devnet client");
    let sender =
        Wallet::create_new(sender_path, password, config).expect("failed to create sender wallet");

    // Don't fund via faucet — balance is 0
    let recipient = iota_sdk::types::Address::ZERO;
    let amount = 100_000_000u64; // 0.1 IOTA

    let result = network
        .send_iota(
            &sender.signer().unwrap(),
            sender.address(),
            recipient,
            amount,
        )
        .await;

    let err = result.err().expect("sending with no balance should fail");
    assert_eq!(err.to_string(), "No IOTA to pay for gas.");
}

#[tokio::test]
#[ignore]
async fn devnet_send_to_self() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = dir.path().join("self-send.wallet");
    let password = b"integration-test";
    let config = devnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create devnet client");
    let wallet =
        Wallet::create_new(path, password, config.clone()).expect("failed to create wallet");

    if !fund(&network, &config, wallet.address(), 1_000_000_000).await {
        return;
    }

    let balance_before = network
        .balance(wallet.address())
        .await
        .expect("failed to query balance before self-send");
    assert!(balance_before > 0, "balance should be > 0 after funding");

    // Send to self
    let send_amount = 100_000_000u64; // 0.1 IOTA
    let result = network
        .send_iota(
            &wallet.signer().unwrap(),
            wallet.address(),
            *wallet.address(),
            send_amount,
        )
        .await
        .expect("self-send failed");

    assert!(
        !result.digest.is_empty(),
        "self-send should produce a digest"
    );

    wait_for_indexer().await;

    // Balance should be slightly less due to gas. On IOTA, gas is always consumed
    // even for self-sends, but the indexer may lag. Just verify we still have funds.
    let balance_after = network
        .balance(wallet.address())
        .await
        .expect("failed to query balance after self-send");

    // Gas cost should make balance_after <= balance_before
    assert!(
        balance_after <= balance_before,
        "balance after self-send should be <= original due to gas, before={balance_before} after={balance_after}"
    );
    assert!(
        balance_after > 0,
        "balance after self-send should still be > 0"
    );
    eprintln!(
        "self-send: before={balance_before} after={balance_after} gas_cost={}",
        balance_before - balance_after
    );
}

#[tokio::test]
#[ignore]
async fn devnet_transaction_history_after_send() {
    let sender_dir = tempfile::tempdir().expect("failed to create temp dir");
    let recipient_dir = tempfile::tempdir().expect("failed to create temp dir");
    let sender_path = sender_dir.path().join("txhist-sender.wallet");
    let recipient_path = recipient_dir.path().join("txhist-recipient.wallet");
    let password = b"integration-test";
    let config = devnet_config();

    let network = NetworkClient::new(&config, false).expect("failed to create devnet client");
    let sender = Wallet::create_new(sender_path, password, config.clone())
        .expect("failed to create sender wallet");
    let recipient = Wallet::create_new(recipient_path, password, config.clone())
        .expect("failed to create recipient wallet");

    if !fund(&network, &config, sender.address(), 1_000_000_000).await {
        return;
    }

    // Send some IOTA
    let amount = 100_000_000u64;
    network
        .send_iota(
            &sender.signer().unwrap(),
            sender.address(),
            *recipient.address(),
            amount,
        )
        .await
        .expect("send_iota failed");

    wait_for_indexer().await;

    // Query sender's outgoing transactions — should have at least 1
    let txs = network
        .transactions(sender.address(), TransactionFilter::Out)
        .await
        .expect("failed to query sender transactions");
    assert!(
        !txs.is_empty(),
        "sender should have at least 1 outgoing transaction after send"
    );
    eprintln!(
        "sender has {} outgoing transaction(s), first digest: {}",
        txs.len(),
        txs[0].digest
    );
}

#[tokio::test]
#[ignore]
async fn testnet_balance_known_address() {
    let config = testnet_config();
    let network = NetworkClient::new(&config, false).expect("failed to create testnet client");

    // Query balance of the zero address — just verify the query succeeds.
    // The zero address may have funds from various test activities.
    let balance = network
        .balance(&iota_sdk::types::Address::ZERO)
        .await
        .expect("failed to query balance of zero address");
    eprintln!("zero address balance on testnet: {balance} nanos");
    // No specific balance assertion — we just verify the RPC call works
}

/// Run a raw GraphQL query.
async fn query(network: &NetworkClient, query: &str) -> serde_json::Value {
    let serde_json::Value::Object(request) = serde_json::json!({ "query": query }) else {
        unreachable!()
    };
    network
        .client()
        .run_query_from_json(request)
        .await
        .expect("raw query failed")
}

/// The account's transactions carry a Move authenticator instead of a plain signature.
#[tokio::test]
#[ignore]
async fn testnet_history_of_smart_account() {
    let network = NetworkClient::new(&testnet_config(), false).unwrap();
    let account = "0x98c5de99c30ea8c8324247d2115de7050a8d246d2ab2739b01a83cfc3cce8853"
        .parse()
        .unwrap();
    let txs = network
        .transactions(&account, TransactionFilter::All)
        .await
        .expect("failed to query history");
    assert!(!txs.is_empty());
}

#[tokio::test]
#[ignore]
async fn devnet_history_with_claim_account() {
    let network = NetworkClient::new(&devnet_config(), false).unwrap();
    let data = query(
        &network,
        "{ transactionBlocks(last: 5, filter: { kind: CLAIM_ACCOUNT }) { nodes { digest sender { address } } } }",
    )
    .await;
    let claims = data["transactionBlocks"]["nodes"].as_array().unwrap();
    assert!(!claims.is_empty(), "no CLAIM_ACCOUNT transaction on devnet");

    // Busy accounts have the claim on an older page.
    let mut shown = 0;
    for claim in claims {
        let sender = claim["sender"]["address"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let txs = network
            .transactions(&sender, TransactionFilter::Out)
            .await
            .expect("failed to query history");
        shown += txs
            .iter()
            .filter(|tx| Some(tx.digest.as_str()) == claim["digest"].as_str())
            .count();
    }
    assert!(
        shown > 0,
        "none of the claims is on its account's newest page"
    );
}

#[tokio::test]
#[ignore]
async fn testnet_build_token_transfer_from_several_coins() {
    let network = NetworkClient::new(&testnet_config(), false).unwrap();
    let sender = iota_sdk::types::Address::ZERO;
    let recipient = iota_sdk::types::Address::new([7; 32]);
    let token = network
        .get_token_balances(&sender)
        .await
        .unwrap()
        .into_iter()
        .find(|t| {
            (2..=50).contains(&t.coin_object_count)
                && t.total_balance > 1
                && !t.coin_type.ends_with("::iota::IOTA")
        })
        .expect("0x0 holds no token in several coins");
    eprintln!("{} in {} coins", token.coin_type, token.coin_object_count);

    for amount in [0, u64::try_from(token.total_balance / 2).unwrap()] {
        let tx = network
            .build_token_transfer(&sender, recipient, &token.coin_type, amount)
            .await
            .unwrap_or_else(|e| panic!("build with amount {amount}: {e:#}"));
        let dry_run = network.client().dry_run_transaction(&tx).await.unwrap();
        assert_eq!(dry_run.error, None, "amount {amount}");
    }
}

#[tokio::test]
#[ignore]
async fn testnet_objects_of_a_transfer_with_many_coins() {
    let network = NetworkClient::new(&testnet_config(), false).unwrap();
    let mut builder =
        iota_sdk::transaction_builder::TransactionBuilder::new(iota_sdk::types::Address::ZERO)
            .with_client(network.client());
    builder.send_iota(iota_sdk::types::Address::new([7; 32]), 1_000_000_000u64);
    let tx = builder.finish().await.expect("build failed");
    let coins = tx.as_opt_v1().unwrap().gas_payment.objects.len();
    assert!(coins >= 16, "0x0 only has {coins} coins, need at least 16");

    let dry_run = network.client().dry_run_transaction(&tx).await.unwrap();
    assert_eq!(dry_run.error, None);
    let objects = network
        .fetch_input_objects(&tx)
        .await
        .expect("object lookup failed");
    assert_eq!(objects.len(), coins);
}

#[tokio::test]
#[ignore]
async fn testnet_metadata_of_many_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let wallet =
        Wallet::create_new(dir.path().join("w.wallet"), b"password", testnet_config()).unwrap();
    let network = NetworkClient::new(&testnet_config(), false).unwrap();
    let service = jota_core::WalletService::new(network, Arc::new(wallet.signer().unwrap()));

    let balances = service
        .network()
        .get_token_balances(&iota_sdk::types::Address::ZERO)
        .await
        .unwrap();
    assert!(
        balances.len() > 15,
        "0x0 only has {} tokens",
        balances.len()
    );
    let shown: Vec<_> = service
        .token_metadata(&balances)
        .await
        .into_iter()
        .map(|m| (m.coin_type, m.symbol, u64::from(m.decimals)))
        .collect();

    let mut expected = Vec::new();
    for balance in &balances {
        let data = query(
            service.network(),
            &format!(
                "{{ coinMetadata(coinType: \"{}\") {{ symbol decimals }} }}",
                balance.coin_type
            ),
        )
        .await;
        let meta = &data["coinMetadata"];
        if !meta.is_null() {
            expected.push((
                balance.coin_type.clone(),
                meta["symbol"].as_str().unwrap_or_default().to_string(),
                meta["decimals"].as_u64().unwrap_or(0),
            ));
        }
    }
    eprintln!(
        "{} of {} tokens have metadata",
        expected.len(),
        balances.len()
    );
    assert!(!expected.is_empty());
    assert_eq!(shown, expected);
}

/// Count the nodes of a connection of `address`, page by page.
async fn count_nodes(network: &NetworkClient, address: &str, connection: &str) -> usize {
    let mut count = 0;
    let mut after = String::from("null");
    loop {
        let data = query(
            network,
            &format!(
                "{{ address(address: \"{address}\") {{ {connection}(first: 25, after: {after}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ __typename }} }} }} }}"
            ),
        )
        .await;
        let page = &data["address"][connection];
        count += page["nodes"].as_array().map_or(0, Vec::len);
        if page["pageInfo"]["hasNextPage"] != true {
            return count;
        }
        after = page["pageInfo"]["endCursor"].to_string();
    }
}

#[tokio::test]
#[ignore]
async fn testnet_all_tokens() {
    let network = NetworkClient::new(&testnet_config(), false).unwrap();
    let zero = iota_sdk::types::Address::ZERO;
    let expected = count_nodes(&network, &zero.to_string(), "balances").await;
    assert!(expected > 50, "0x0 only has {expected} tokens");
    let tokens = network.get_token_balances(&zero).await.unwrap();
    assert_eq!(tokens.len(), expected);
}

/// Read-only.
#[tokio::test]
#[ignore]
async fn mainnet_all_stakes() {
    let config = NetworkConfig {
        network: Network::Mainnet,
        custom_url: None,
    };
    let network = NetworkClient::new(&config, false).unwrap();
    let data = query(
        &network,
        "{ objects(first: 50, filter: { type: \"0x3::staking_pool::StakedIota\" }) { nodes { owner { ... on AddressOwner { owner { address } } } } } }",
    )
    .await;
    let mut owners: Vec<&str> = data["objects"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|node| node["owner"]["owner"]["address"].as_str())
        .collect();
    owners.sort_unstable();
    owners.dedup();

    for owner in owners {
        let expected = count_nodes(&network, owner, "stakedIotas").await;
        if expected > 50 {
            eprintln!("{owner} has {expected} stakes");
            let stakes = network.get_stakes(&owner.parse().unwrap()).await.unwrap();
            assert_eq!(stakes.len(), expected);
            return;
        }
    }
    panic!("no owner with more than 50 stakes among these objects");
}

/// Test that sending 0 IOTA is rejected at the command parsing level.
/// This doesn't need network access — it tests the full command parse path.
#[tokio::test]
async fn devnet_send_zero_rejected() {
    // "transfer <valid_address> 0" should fail at the Command::parse level
    let result = Command::parse(
        "transfer 0x0000000000000000000000000000000000000000000000000000000000000000 0",
    );
    assert!(
        result.is_err(),
        "sending 0 IOTA should be rejected at parse time"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("Cannot send 0"),
        "error should mention 0 IOTA, got: {err}"
    );
}

// --- Offline integration tests (no network needed) ---

#[test]
fn wallet_create_open_recover_roundtrip() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path1 = dir.path().join("original.wallet");
    let path2 = dir.path().join("recovered.wallet");
    let password = b"test-password";
    let config = testnet_config();

    let wallet = Wallet::create_new(path1.clone(), password, config.clone())
        .expect("failed to create wallet");
    let mnemonic = wallet.mnemonic().unwrap().to_string();
    let address = *wallet.address();

    // Reopen from disk
    let reopened = Wallet::open(&path1, password).expect("failed to open wallet");
    assert_eq!(*reopened.address(), address);
    assert_eq!(reopened.mnemonic().unwrap(), mnemonic);

    // Recover from mnemonic
    let recovered = Wallet::recover_from_mnemonic(path2, password, &mnemonic, config)
        .expect("failed to recover wallet");
    assert_eq!(*recovered.address(), address);
}

#[test]
fn wallet_account_switching_persists() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = dir.path().join("accounts.wallet");
    let password = b"test-password";
    let config = testnet_config();

    let mut wallet =
        Wallet::create_new(path.clone(), password, config).expect("failed to create wallet");
    let addr0 = *wallet.address();

    // Switch to account 1
    wallet.switch_account(1).expect("failed to switch account");
    let addr1 = *wallet.address();
    assert_ne!(
        addr0, addr1,
        "different accounts should have different addresses"
    );

    // Save and reopen
    wallet.save(password).expect("failed to save wallet");
    let reopened = Wallet::open(&path, password).expect("failed to reopen wallet");
    assert_eq!(
        *reopened.address(),
        addr1,
        "reopened wallet should be on account 1"
    );
    assert_eq!(reopened.account_index(), 1);
}

#[test]
fn wallet_wrong_password_rejected() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let path = dir.path().join("locked.wallet");

    Wallet::create_new(path.clone(), b"correct", testnet_config())
        .expect("failed to create wallet");

    let result = Wallet::open(&path, b"wrong");
    assert!(result.is_err(), "wrong password should fail");
}

#[test]
fn wallet_meta_roundtrip() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let wallet_path = dir.path().join("meta-test.wallet");

    // Create the wallet file so list_wallets finds it
    std::fs::write(&wallet_path, b"dummy").unwrap();

    // Write meta
    jota_core::write_wallet_meta(&wallet_path, jota_core::WalletType::Software)
        .expect("failed to write meta");

    let entries = jota_core::list_wallets(dir.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "meta-test");
    assert!(matches!(
        entries[0].wallet_type,
        jota_core::WalletType::Software
    ));
}

#[test]
fn cache_commit_sync_atomic() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let db_path = dir.path().join("test-cache.db");
    let cache = TransactionCache::open_at(&db_path).expect("failed to open cache");

    let sent = vec![TransactionSummary {
        digest: "0xsent1".to_string(),
        direction: Some(TransactionDirection::Out),
        timestamp: None,
        sender: Some("0xsender".to_string()),
        amount: Some(1_000_000_000),
        fee: Some(500_000),
        epoch: 10,
        lamport_version: 100,
    }];

    let recv = vec![TransactionSummary {
        digest: "0xrecv1".to_string(),
        direction: Some(TransactionDirection::In),
        timestamp: None,
        sender: Some("0xother".to_string()),
        amount: Some(2_000_000_000),
        fee: None,
        epoch: 10,
        lamport_version: 101,
    }];

    // commit_sync should write everything atomically
    cache
        .commit_sync("testnet", "0xme", &sent, &recv, 42)
        .expect("commit_sync failed");

    // Verify all data landed
    let digests = cache.known_digests("testnet", "0xme").unwrap();
    assert!(digests.contains("0xsent1"));
    assert!(digests.contains("0xrecv1"));
    assert_eq!(cache.get_sync_epoch("testnet", "0xme").unwrap(), 42);
}

#[test]
fn cache_commit_sync_empty_batches() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let db_path = dir.path().join("empty-sync.db");
    let cache = TransactionCache::open_at(&db_path).expect("failed to open cache");

    // Empty sent + recv should still update sync epoch
    cache
        .commit_sync("testnet", "0xme", &[], &[], 5)
        .expect("empty commit_sync failed");

    assert_eq!(cache.get_sync_epoch("testnet", "0xme").unwrap(), 5);
    let digests = cache.known_digests("testnet", "0xme").unwrap();
    assert!(digests.is_empty());
}

#[test]
fn cache_isolation_across_networks() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let db_path = dir.path().join("isolation.db");
    let cache = TransactionCache::open_at(&db_path).expect("failed to open cache");

    let tx = vec![TransactionSummary {
        digest: "0xaaa".to_string(),
        direction: Some(TransactionDirection::Out),
        timestamp: None,
        sender: Some("0xsender".to_string()),
        amount: Some(100),
        fee: None,
        epoch: 1,
        lamport_version: 1,
    }];

    cache
        .commit_sync("testnet", "0xaddr", &tx, &[], 10)
        .unwrap();

    // Same address on mainnet should see nothing
    let mainnet_digests = cache.known_digests("mainnet", "0xaddr").unwrap();
    assert!(mainnet_digests.is_empty());
    assert_eq!(cache.get_sync_epoch("mainnet", "0xaddr").unwrap(), 0);

    // Same network, different address should see nothing
    let other_digests = cache.known_digests("testnet", "0xother").unwrap();
    assert!(other_digests.is_empty());
}

#[test]
fn cache_epoch_deltas_with_commit_sync() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let db_path = dir.path().join("deltas.db");
    let cache = TransactionCache::open_at(&db_path).expect("failed to open cache");

    let sent = vec![TransactionSummary {
        digest: "0xout".to_string(),
        direction: Some(TransactionDirection::Out),
        timestamp: None,
        sender: Some("0xme".to_string()),
        amount: Some(1_000_000_000),
        fee: Some(500_000),
        epoch: 5,
        lamport_version: 10,
    }];

    let recv = vec![TransactionSummary {
        digest: "0xin".to_string(),
        direction: Some(TransactionDirection::In),
        timestamp: None,
        sender: Some("0xother".to_string()),
        amount: Some(3_000_000_000),
        fee: None,
        epoch: 5,
        lamport_version: 11,
    }];

    cache
        .commit_sync("testnet", "0xme", &sent, &recv, 5)
        .unwrap();

    let deltas = cache.query_epoch_deltas("testnet", "0xme").unwrap();
    assert_eq!(deltas.len(), 1);
    // net = 3_000_000_000 - (1_000_000_000 + 500_000) = 1_999_500_000
    assert_eq!(deltas[0], (5, 1_999_500_000));
}

#[test]
fn validate_wallet_name_rejects_traversal() {
    assert!(jota_core::validate_wallet_name("my-wallet").is_ok());
    assert!(jota_core::validate_wallet_name("../etc/passwd").is_err());
    assert!(jota_core::validate_wallet_name("foo/bar").is_err());
    assert!(jota_core::validate_wallet_name("").is_err());
}
