/// The multisig commands on files written by v0.2.7. A single test, because the store's
/// location comes from the environment.
use std::path::Path;
use std::sync::Arc;

use jota_core::wallet::{Network, NetworkConfig, Wallet};
use jota_core::{Command, NetworkClient, WalletService};

#[tokio::test]
async fn mixed_multisig_needs_every_signature() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v0.2.7");
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_DATA_HOME", dir.path());
    std::env::set_var("HOME", dir.path());
    let proposals = jota_core::data_dir().unwrap().join("multisig/proposals");
    assert!(proposals.starts_with(dir.path()));

    let config = NetworkConfig {
        network: Network::Testnet,
        custom_url: None,
    };
    let wallet =
        Wallet::create_new(dir.path().join("w.wallet"), b"password", config.clone()).unwrap();
    let online = WalletService::new(
        NetworkClient::new(&config, false).unwrap(),
        Arc::new(wallet.signer().unwrap()),
    );
    let offline = WalletService::new(
        NetworkClient::new_custom("http://127.0.0.1:1", true).unwrap(),
        Arc::new(wallet.signer().unwrap()),
    );
    let run = |service: &'static WalletService, line: String| {
        let wallet = &wallet;
        async move {
            Command::parse(&line)
                .unwrap()
                .execute(wallet, service, false, false, None)
                .await
        }
    };
    let online: &'static _ = Box::leak(Box::new(online));
    let offline: &'static _ = Box::leak(Box::new(offline));

    let import = format!("multisig import {}/mixed.jota-multisig", fixtures.display());
    let out = run(online, import).await.unwrap();
    assert!(out.contains("Warning: Mixed key types"), "{out}");
    let out = run(online, "multisig list".into()).await.unwrap();
    assert!(out.contains("every member has to sign"), "{out}");
    let out = run(offline, "multisig show mixed".into()).await.unwrap();
    assert!(
        out.contains("Balance:  unknown (Failed to query balance"),
        "{out}"
    );
    assert!(out.contains("Mixed key types"), "{out}");

    let expected: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixtures.join("expected.json")).unwrap()).unwrap();
    let digest = expected["committees"][2]["proposal"].as_str().unwrap();
    std::fs::copy(
        fixtures.join(format!("multisig/proposals/{digest}.json")),
        proposals.join(format!("{digest}.json")),
    )
    .unwrap();
    let id = &digest[..8];

    let out = run(online, format!("multisig proposal {id}"))
        .await
        .unwrap();
    assert!(out.contains("Status:   pending"), "{out}");
    assert!(out.contains("Missing: Erin."), "{out}");
    let out = run(online, "multisig proposals".into()).await.unwrap();
    assert!(out.contains("pending"), "{out}");
    let add = format!(
        "multisig add-sig {id} {}/mixed.jota-sig",
        fixtures.display()
    );
    let out = run(online, add).await.unwrap();
    assert!(out.contains("Threshold met!"), "{out}");
    let out = run(online, format!("multisig proposal {id}"))
        .await
        .unwrap();
    assert!(out.contains("Status:   ready"), "{out}");
}
