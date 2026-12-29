/// Files, addresses and signatures written by v0.2.7 stay readable and byte-identical.
use std::path::{Path, PathBuf};

use base64ct::{Base64, Encoding};
use iota_sdk::crypto::ed25519::Ed25519PrivateKey;
use iota_sdk::crypto::multisig::MultisigAggregator;
use iota_sdk::crypto::FromMnemonic;
use iota_sdk::crypto::IotaSigner;
use iota_sdk::types::{Address, MultisigCommittee, Transaction, UserSignature};
use jota_core::multisig::{
    compute_tx_digest, validate_signature, MultisigFile, MultisigStore, ProposalFile, SignatureFile,
};
use jota_core::network::{TransactionDirection, TransactionFilter};
use jota_core::{bcs, HardwareKind, Signer, TransactionCache, Wallet};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v0.2.7")
}

fn expected() -> Value {
    serde_json::from_str(&read("expected.json")).unwrap()
}

fn read(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(name)).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn copy_to_temp(names: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        let target = dir.path().join(name);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(fixtures().join(name), target).unwrap();
    }
    dir
}

fn assert_json_round_trip<T: DeserializeOwned + Serialize>(name: &str) -> T {
    let original = read(name);
    let value: T = serde_json::from_str(&original).unwrap();
    assert_eq!(serde_json::to_string_pretty(&value).unwrap(), original);
    value
}

fn proposal_name(digest: &Value) -> String {
    format!("multisig/proposals/{}.json", text(digest))
}

#[test]
fn software_wallet() {
    let expected = expected();
    let dir = copy_to_temp(&["software.wallet"]);
    let wallet = Wallet::open(
        &dir.path().join("software.wallet"),
        text(&expected["password"]).as_bytes(),
    )
    .unwrap();

    assert_eq!(wallet.mnemonic(), expected["mnemonic"].as_str());
    assert_eq!(wallet.account_index(), 0);
    let accounts: Vec<u64> = wallet.known_accounts().iter().map(|a| a.index).collect();
    assert_eq!(accounts, [0, 1, 7]);

    let addresses = expected["addresses"].as_array().unwrap();
    assert_eq!(addresses.len(), 3);
    for entry in addresses {
        let index = entry["index"].as_u64().unwrap();
        assert_eq!(
            wallet.derive_address_for(index).unwrap().to_string(),
            text(&entry["address"])
        );
    }

    let message = &expected["message"];
    let signed = wallet
        .signer()
        .unwrap()
        .sign_message(text(&message["text"]).as_bytes())
        .unwrap();
    assert_eq!(signed.signature, text(&message["signature"]));
    assert_eq!(signed.public_key, text(&message["public_key"]));
}

#[test]
fn hardware_wallet() {
    let expected = expected();
    let dir = copy_to_temp(&["hardware.wallet"]);
    let wallet = Wallet::open(
        &dir.path().join("hardware.wallet"),
        text(&expected["password"]).as_bytes(),
    )
    .unwrap();
    assert_eq!(wallet.hardware_kind(), Some(HardwareKind::Ledger));
    assert_eq!(
        wallet.address().to_string(),
        text(&expected["hardware_address"])
    );
}

#[test]
fn transactions() {
    let expected = expected();
    let key = Ed25519PrivateKey::from_mnemonic(text(&expected["mnemonic"]), None, None).unwrap();
    let transactions = expected["transactions"].as_array().unwrap();
    assert_eq!(transactions.len(), 2);
    for entry in transactions {
        let bytes = Base64::decode_vec(text(&entry["bcs"])).unwrap();
        let tx: Transaction = bcs::from_bytes(&bytes).unwrap();
        assert_eq!(bcs::to_bytes(&tx).unwrap(), bytes);
        assert_eq!(tx.digest().to_string(), text(&entry["digest"]));
        assert_eq!(
            compute_tx_digest(&bytes).unwrap(),
            text(&entry["signing_digest"])
        );
        assert_eq!(
            key.sign_transaction(&tx).unwrap().to_base64(),
            text(&entry["signature"])
        );
        let parsed = UserSignature::from_base64(text(&entry["signature"])).unwrap();
        assert_eq!(parsed.to_base64(), text(&entry["signature"]));
    }
}

#[test]
fn multisig_store() {
    let expected = expected();
    let committees = expected["committees"].as_array().unwrap();
    assert_eq!(committees.len(), 3);
    for entry in committees {
        let name = text(&entry["name"]);
        let config_name = format!("multisig/{name}.json");
        let proposal_name = proposal_name(&entry["proposal"]);
        let dir = copy_to_temp(&[&config_name, &proposal_name]);
        let store = MultisigStore::open_at(dir.path().join("multisig")).unwrap();

        let config = store.load_config(name).unwrap();
        assert_eq!(config.address().to_string(), text(&entry["address"]));
        let committee: MultisigCommittee =
            serde_json::from_value(entry["committee"].clone()).unwrap();
        assert_eq!(committee, config.committee);
        assert_eq!(
            serde_json::to_value(&committee).unwrap(),
            entry["committee"]
        );

        let mut proposal = store.load_proposal(text(&entry["proposal"])).unwrap();
        assert_eq!(proposal.multisig_address, text(&entry["address"]));
        assert_eq!(
            compute_tx_digest(&proposal.tx_bytes).unwrap(),
            proposal.tx_digest
        );
        let signatures = std::mem::take(&mut proposal.signatures);
        assert!(!signatures.is_empty());
        for s in signatures {
            validate_signature(
                &config.committee,
                &proposal.tx_bytes,
                &s.member_key,
                &s.signature,
                &proposal.signatures,
            )
            .unwrap();
            proposal.signatures.push(s);
        }

        store.save_config(&config).unwrap();
        store.save_proposal(&proposal).unwrap();
        for file in [&config_name, &proposal_name] {
            let written = std::fs::read_to_string(dir.path().join(file)).unwrap();
            assert_eq!(written, read(file), "{file}");
        }
    }
}

#[test]
fn shared_multisig_files() {
    let expected = expected();
    let mixed = &expected["committees"][2];

    let multisig: MultisigFile = assert_json_round_trip("mixed.jota-multisig");
    multisig.validate("testnet").unwrap();
    let committee = multisig.to_committee().unwrap();
    assert_eq!(
        committee.derive_address().to_string(),
        text(&mixed["address"])
    );

    let proposal: ProposalFile = assert_json_round_trip("mixed.jota-proposal");
    proposal.validate("testnet").unwrap();
    let tx_bytes = Base64::decode_vec(&proposal.tx_bytes).unwrap();
    assert_eq!(proposal.signatures.len(), 2);

    let signature: SignatureFile = assert_json_round_trip("mixed.jota-sig");
    signature.validate().unwrap();
    assert_eq!(signature.tx_digest, compute_tx_digest(&tx_bytes).unwrap());
    validate_signature(
        &committee,
        &tx_bytes,
        &signature.public_key,
        &signature.signature,
        &[],
    )
    .unwrap();
}

#[test]
fn ed25519_aggregate() {
    let expected = expected();
    let entry = &expected["committees"][0];
    let committee: MultisigCommittee = serde_json::from_value(entry["committee"].clone()).unwrap();
    let dir = copy_to_temp(&[&proposal_name(&entry["proposal"])]);
    let proposal = MultisigStore::open_at(dir.path().join("multisig"))
        .unwrap()
        .load_proposal(text(&entry["proposal"]))
        .unwrap();
    let tx: Transaction = bcs::from_bytes(&proposal.tx_bytes).unwrap();

    let me = Ed25519PrivateKey::from_mnemonic(text(&expected["mnemonic"]), None, None).unwrap();
    let carol = Ed25519PrivateKey::new([3; 32]);
    let mut aggregator = MultisigAggregator::new_with_transaction(committee, &tx);
    for key in [me, carol] {
        aggregator
            .add_signature(key.sign_transaction(&tx).unwrap())
            .unwrap();
    }
    let aggregate = UserSignature::Multisig(aggregator.finish().unwrap());
    assert_eq!(aggregate.to_base64(), text(&expected["ed25519_aggregate"]));
}

#[test]
fn transaction_cache() {
    let expected = expected();
    let dir = copy_to_temp(&["cache/transactions.db"]);
    let cache = TransactionCache::open_at(&dir.path().join("cache/transactions.db")).unwrap();
    let address: Address = text(&expected["addresses"][0]["address"]).parse().unwrap();
    let address = address.to_string();

    assert_eq!(cache.get_sync_epoch("testnet", &address).unwrap(), 42);
    let page = cache
        .query("testnet", &address, &TransactionFilter::All, 10, 0)
        .unwrap();
    let rows: Vec<_> = page
        .transactions
        .iter()
        .map(|t| {
            assert_eq!(t.sender.as_deref(), Some(address.as_str()));
            (
                t.digest.as_str(),
                t.direction.unwrap(),
                t.amount,
                t.fee,
                t.epoch,
                t.lamport_version,
            )
        })
        .collect();
    use TransactionDirection::{In, Out};
    assert_eq!(
        rows,
        [
            ("sent-2", Out, None, None, 42, 950),
            ("sent-1", Out, Some(1_500_000_000), Some(1_004_000), 41, 900),
            ("recv-1", In, Some(7), Some(12), 40, 850),
        ]
    );
}
