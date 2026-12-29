use anyhow::{bail, Context, Result};
use iota_sdk::crypto::multisig::MultisigAggregator;
use iota_sdk::crypto::simple::SimpleVerifier;
use iota_sdk::crypto::Verifier;
use iota_sdk::types::{
    Address, MultisigCommittee, MultisigMemberSignature, PublicKey, SimpleSignature, Transaction,
    TransactionEffects, UserSignature,
};

use super::formats::SignatureEntry;
use super::{CollectedSignature, MultisigConfig, ProposalStatus, TransactionProposal};
use crate::error::sdk_error;
use crate::network::transfer::{extract_transfer_amount, extract_transfer_recipient};
use crate::network::NetworkClient;
use crate::network::TransferResult;
use crate::signer::Signer;

// ── Transaction building ───────────────────────────────────────────────

/// Build an unsigned IOTA transfer from a multisig address.
pub async fn build_transfer(
    network: &NetworkClient,
    sender: &Address,
    recipient: Address,
    amount: u64,
) -> Result<Transaction> {
    use iota_sdk::transaction_builder::TransactionBuilder;

    let mut builder = TransactionBuilder::new(*sender).with_client(network.client());
    builder.send_iota(recipient, amount);
    builder
        .finish()
        .await
        .map_err(|e| sdk_error(e, "Failed to build multisig transfer transaction"))
}

// ── Signing ────────────────────────────────────────────────────────────

/// Sign a proposal with the local signer. Returns the member key and signature.
pub async fn sign_proposal(
    network: &NetworkClient,
    signer: &dyn Signer,
    tx_bytes: &[u8],
) -> Result<(PublicKey, MultisigMemberSignature)> {
    let tx: Transaction = bcs::from_bytes(tx_bytes).context("Failed to deserialize transaction")?;

    let objects = network.fetch_input_objects(&tx).await?;
    let user_sig = signer.sign_transaction(&tx, &objects)?;

    extract_member_signature(user_sig)
}

fn extract_member_signature(sig: UserSignature) -> Result<(PublicKey, MultisigMemberSignature)> {
    match sig {
        UserSignature::Simple(SimpleSignature::Ed25519 {
            signature,
            public_key,
        }) => Ok((
            PublicKey::Ed25519(public_key),
            MultisigMemberSignature::Ed25519(signature),
        )),
        _ => bail!("Only Ed25519 local signing is supported for multisig in v1."),
    }
}

// ── Signature validation ───────────────────────────────────────────────

/// Validate an incoming signature against a proposal's transaction bytes.
///
/// Checks:
/// 1. The public key belongs to the committee
/// 2. The signature cryptographically verifies against tx_bytes
/// 3. No duplicate (same member hasn't already signed)
pub fn validate_signature(
    committee: &MultisigCommittee,
    tx_bytes: &[u8],
    member_key: &PublicKey,
    member_sig: &MultisigMemberSignature,
    existing_signatures: &[CollectedSignature],
) -> Result<()> {
    // Check member is in committee
    if !committee
        .members()
        .iter()
        .any(|m| m.public_key() == member_key)
    {
        bail!("Signer is not a member of this multisig committee.");
    }

    // Check not duplicate
    if existing_signatures
        .iter()
        .any(|s| &s.member_key == member_key)
    {
        bail!("This member has already signed this proposal.");
    }

    // Cryptographic verification: reconstruct UserSignature::Simple and verify
    // against the transaction's signing digest using the SDK's SimpleVerifier.
    let tx: Transaction = bcs::from_bytes(tx_bytes).context("Failed to deserialize transaction")?;
    let signing_digest = tx.signing_digest();
    let simple_sig = reconstruct_simple_signature(member_key, member_sig)?;

    SimpleVerifier
        .verify(&signing_digest, &simple_sig)
        .map_err(|e| anyhow::anyhow!("Signature verification failed: {e}"))?;

    Ok(())
}

/// Reconstruct a `SimpleSignature` from member key + member signature.
fn reconstruct_simple_signature(
    key: &PublicKey,
    sig: &MultisigMemberSignature,
) -> Result<SimpleSignature> {
    match (key, sig) {
        (PublicKey::Ed25519(pk), MultisigMemberSignature::Ed25519(s)) => {
            Ok(SimpleSignature::Ed25519 {
                signature: *s,
                public_key: *pk,
            })
        }
        (PublicKey::Secp256k1(pk), MultisigMemberSignature::Secp256k1(s)) => {
            Ok(SimpleSignature::Secp256k1 {
                signature: *s,
                public_key: *pk,
            })
        }
        (PublicKey::Secp256r1(pk), MultisigMemberSignature::Secp256r1(s)) => {
            Ok(SimpleSignature::Secp256r1 {
                signature: *s,
                public_key: *pk,
            })
        }
        _ => bail!("Unsupported or mismatched key/signature scheme combination."),
    }
}

/// Reconstruct a `UserSignature::Simple` from member key + member signature.
fn reconstruct_user_signature(
    key: &PublicKey,
    sig: &MultisigMemberSignature,
) -> Result<UserSignature> {
    reconstruct_simple_signature(key, sig).map(UserSignature::Simple)
}

// ── Aggregation + submission ───────────────────────────────────────────

/// Aggregate collected signatures and submit the multisig transaction.
///
/// Updates the proposal's status, also when it returns an error, so save the proposal in
/// either case. A transaction that already exists on the network isn't submitted again.
pub async fn aggregate_and_submit(
    network: &NetworkClient,
    config: &MultisigConfig,
    proposal: &mut TransactionProposal,
) -> Result<TransferResult> {
    let tx: Transaction =
        bcs::from_bytes(&proposal.tx_bytes).context("Failed to deserialize transaction")?;

    let existing = network
        .client()
        .transaction_effects(tx.digest())
        .await
        .map_err(|e| {
            let context = format!("Failed to look up the transaction: {e}");
            sdk_error(e, context)
        })?;
    if let Some(effects) = existing {
        return record_outcome(proposal, &effects);
    }
    if proposal.expires_at.is_some_and(|at| timestamp_now() > at) {
        bail!("Proposal has expired.");
    }
    update_proposal_status(&config.committee, proposal);
    if proposal.status == ProposalStatus::Pending {
        bail!(config.still_needed(proposal));
    }

    // Aggregate signatures
    let mut aggregator = MultisigAggregator::new_with_transaction(config.committee.clone(), &tx);

    for sig in &proposal.signatures {
        let user_sig = reconstruct_user_signature(&sig.member_key, &sig.signature)?;
        aggregator
            .add_signature(user_sig)
            .map_err(|e| anyhow::anyhow!("Failed to add signature to aggregator: {e}"))?;
    }

    let aggregated = aggregator
        .finish()
        .map_err(|e| anyhow::anyhow!("Failed to aggregate signatures: {e}"))?;

    // Used or missing objects arrive as an error, the same as network trouble, so only a
    // result with an error makes the proposal stale.
    let dry_run = network
        .client()
        .dry_run_transaction(&tx)
        .await
        .map_err(|e| {
            let context = format!("Dry run failed: {e}");
            sdk_error(e, context)
        })?;
    if let Some(err) = dry_run.error {
        proposal.status = ProposalStatus::Stale {
            reason: format!("Dry-run failed: {err}"),
        };
        bail!("Transaction dry-run failed (objects may be stale): {err}");
    }

    let effects = network
        .execute(UserSignature::Multisig(aggregated), &tx)
        .await?;
    record_outcome(proposal, &effects)
}

fn record_outcome(
    proposal: &mut TransactionProposal,
    effects: &TransactionEffects,
) -> Result<TransferResult> {
    let effects = effects.as_v1();
    if let Some(error) = effects.status.error() {
        proposal.status = ProposalStatus::Failed {
            reason: format!("{error:?}"),
        };
        bail!(
            "Multisig transaction failed: {error:?} (digest: {})",
            effects.transaction_digest
        );
    }
    let result = TransferResult::from(effects);
    proposal.status = ProposalStatus::Submitted {
        digest: result.digest.clone(),
    };
    Ok(result)
}

// ── Transaction digest ─────────────────────────────────────────────────

/// Compute the hex-encoded signing digest of a transaction.
pub fn compute_tx_digest(tx_bytes: &[u8]) -> Result<String> {
    let tx: Transaction = bcs::from_bytes(tx_bytes).context("Failed to deserialize transaction")?;
    let digest = tx.signing_digest();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

// ── Transaction description ────────────────────────────────────────────

pub struct TransactionDescription {
    pub sender: String,
    pub recipient: Option<String>,
    pub amount: Option<u64>,
    pub gas_budget: u64,
}

/// Decode transaction bytes to extract a human-readable description.
pub fn describe_transaction(tx_bytes: &[u8]) -> Result<TransactionDescription> {
    let tx: Transaction =
        bcs::from_bytes(tx_bytes).context("Failed to deserialize transaction bytes")?;
    let v1 = tx.as_opt_v1().context("Unsupported transaction version")?;

    let amount = extract_transfer_amount(&v1.kind);
    let recipient = extract_transfer_recipient(&v1.kind);
    let gas_budget = v1.gas_payment.budget;
    let sender = v1.sender;

    Ok(TransactionDescription {
        sender: sender.to_string(),
        recipient,
        amount,
        gas_budget,
    })
}

// ── Signature merging ──────────────────────────────────────────────────

/// Merge new signatures from a list of `SignatureEntry` into an existing proposal.
/// Only adds signatures that pass validation and aren't already present.
/// Returns the number of newly added signatures.
pub fn merge_signatures(
    committee: &MultisigCommittee,
    proposal: &mut TransactionProposal,
    incoming: &[SignatureEntry],
) -> Result<usize> {
    let mut added = 0;
    for entry in incoming {
        // Skip if already have this signer
        if proposal
            .signatures
            .iter()
            .any(|s| s.member_key == entry.public_key)
        {
            continue;
        }

        // Validate the signature
        validate_signature(
            committee,
            &proposal.tx_bytes,
            &entry.public_key,
            &entry.signature,
            &proposal.signatures,
        )?;

        let signed_at = timestamp_now();
        proposal.signatures.push(CollectedSignature {
            member_key: entry.public_key.clone(),
            signature: entry.signature.clone(),
            signed_at,
        });
        added += 1;
    }

    update_proposal_status(committee, proposal);

    Ok(added)
}

/// Set an open proposal to Ready or Pending, depending on the signatures it has.
///
/// The store doesn't know the committee, so call this after loading a proposal.
pub fn update_proposal_status(committee: &MultisigCommittee, proposal: &mut TransactionProposal) {
    if !matches!(
        proposal.status,
        ProposalStatus::Pending | ProposalStatus::Ready
    ) {
        return;
    }
    let signed = committee.members().iter().filter(|m| {
        proposal
            .signatures
            .iter()
            .any(|s| &s.member_key == m.public_key())
    });
    // The network wants every signature when Ed25519 is mixed with other key types.
    let ready = if committee.is_mixed_ed25519() {
        signed.count() == committee.members().len()
    } else {
        signed.map(|m| u16::from(m.weight())).sum::<u16>() >= committee.threshold()
    };
    proposal.status = if ready {
        ProposalStatus::Ready
    } else {
        ProposalStatus::Pending
    };
}

pub fn timestamp_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Format a unix timestamp as ISO 8601 UTC.
pub fn format_timestamp(unix_secs: i64) -> String {
    if unix_secs < 0 {
        return "1970-01-01T00:00:00Z".to_string();
    }
    let secs = unix_secs as u64;
    let days = secs / 86400;
    let time_secs = secs % 86400;
    let hours = time_secs / 3600;
    let minutes = (time_secs % 3600) / 60;
    let seconds = time_secs % 60;

    let (year, month, day) = days_to_ymd(days);
    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z")
}

/// Civil calendar date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_to_ymd(days: u64) -> (u64, u64, u64) {
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multisig::MultisigStore;
    use crate::network::test_server::{dry_run, on_chain, serve, Reply, Step};
    use crate::wallet::Network;
    use iota_sdk::crypto::ed25519::Ed25519PrivateKey;
    use iota_sdk::crypto::IotaSigner;
    use iota_sdk::types::{
        ExecutionError, ExecutionStatus, GasPayment, MultisigMember, ProgrammableTransaction,
        TransactionDigest, TransactionExpiration, TransactionKind, TransactionV1,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A 2-of-2 committee and a proposal both members have signed.
    fn signed_proposal() -> (MultisigConfig, TransactionProposal, TransactionDigest) {
        let keys = [2, 3].map(|n| Ed25519PrivateKey::new([n; 32]));
        let members = keys
            .iter()
            .map(|k| MultisigMember::new(k.public_key(), 1))
            .collect();
        let committee = MultisigCommittee::new(members, 2).unwrap();
        let sender = committee.derive_address();
        let tx = Transaction::V1(TransactionV1 {
            kind: TransactionKind::Programmable(ProgrammableTransaction {
                inputs: vec![],
                commands: vec![],
            }),
            sender,
            gas_payment: GasPayment {
                objects: vec![],
                owner: sender,
                price: 1000,
                budget: 1000,
            },
            expiration: TransactionExpiration::None,
        });
        let tx_bytes = bcs::to_bytes(&tx).unwrap();
        let signatures = keys
            .iter()
            .map(|k| {
                let (member_key, signature) =
                    extract_member_signature(k.sign_transaction(&tx).unwrap()).unwrap();
                CollectedSignature {
                    member_key,
                    signature,
                    signed_at: 0,
                }
            })
            .collect();
        let mut proposal = TransactionProposal {
            tx_digest: compute_tx_digest(&tx_bytes).unwrap(),
            multisig_address: sender.to_string(),
            tx_bytes,
            proposer: "me".into(),
            created_at: 0,
            expires_at: None,
            signatures,
            status: ProposalStatus::Pending,
        };
        update_proposal_status(&committee, &mut proposal);
        assert_eq!(proposal.status, ProposalStatus::Ready);
        let config = MultisigConfig {
            name: "test".into(),
            committee,
            labels: vec!["me".into(), "bob".into()],
            network: Network::Testnet,
            my_key: None,
        };
        (config, proposal, tx.digest())
    }

    async fn network<F>(handler: F) -> NetworkClient
    where
        F: Fn(Step) -> Reply + Send + Sync + 'static,
    {
        let url = serve(move |request| handler(Step::of(request))).await;
        NetworkClient::new_custom(&url, true).unwrap()
    }

    #[tokio::test]
    async fn unknown_outcome_is_resolved_without_a_second_submission() {
        let (config, mut proposal, digest) = signed_proposal();
        let steps = Arc::new(Mutex::new(Vec::new()));
        let log = steps.clone();
        // Executes the submission, but loses the answer.
        let network = network(move |step| {
            let mut log = log.lock().unwrap();
            let submitted = log.contains(&Step::Submit);
            log.push(step);
            match step {
                Step::Submit => Reply {
                    status: 502,
                    ..Reply::json(json!({}))
                },
                Step::Lookup if submitted => on_chain(digest, ExecutionStatus::Success),
                step => step.succeed(digest),
            }
        })
        .await;

        let err = aggregate_and_submit(&network, &config, &mut proposal)
            .await
            .err()
            .unwrap();
        assert!(
            err.to_string().contains(&format!("{digest} was submitted")),
            "{err}"
        );
        assert_eq!(proposal.status, ProposalStatus::Ready);
        assert_eq!(proposal.signatures.len(), 2);

        let dir = tempfile::tempdir().unwrap();
        let store = MultisigStore::open_at(dir.path().join("multisig")).unwrap();
        store.save_proposal(&proposal).unwrap();
        let mut proposal = store.load_proposal(&proposal.tx_digest).unwrap();

        let result = aggregate_and_submit(&network, &config, &mut proposal)
            .await
            .unwrap();
        assert_eq!(result.digest, digest.to_string());
        let submitted = ProposalStatus::Submitted {
            digest: digest.to_string(),
        };
        assert_eq!(proposal.status, submitted);
        assert_eq!(
            *steps.lock().unwrap(),
            [Step::Lookup, Step::DryRun, Step::Submit, Step::Lookup]
        );
    }

    #[tokio::test]
    async fn expired_proposal_is_looked_up_but_not_submitted() {
        let (config, mut proposal, digest) = signed_proposal();
        proposal.expires_at = Some(1);
        let unsent = network(move |step| {
            assert_eq!(step, Step::Lookup);
            step.succeed(digest)
        })
        .await;
        let err = aggregate_and_submit(&unsent, &config, &mut proposal)
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Proposal has expired.");
        assert_eq!(proposal.status, ProposalStatus::Ready);

        let sent = network(move |_| on_chain(digest, ExecutionStatus::Success)).await;
        aggregate_and_submit(&sent, &config, &mut proposal)
            .await
            .unwrap();
        assert!(matches!(proposal.status, ProposalStatus::Submitted { .. }));
    }

    #[tokio::test]
    async fn pending_proposal_can_turn_out_submitted() {
        let (config, mut proposal, digest) = signed_proposal();
        proposal.signatures.pop();
        update_proposal_status(&config.committee, &mut proposal);

        let unsent = network(move |step| {
            assert_eq!(step, Step::Lookup);
            step.succeed(digest)
        })
        .await;
        let err = aggregate_and_submit(&unsent, &config, &mut proposal)
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Need 1 more weight to meet threshold.");

        let sent = network(move |_| on_chain(digest, ExecutionStatus::Success)).await;
        aggregate_and_submit(&sent, &config, &mut proposal)
            .await
            .unwrap();
        assert!(matches!(proposal.status, ProposalStatus::Submitted { .. }));
    }

    #[tokio::test]
    async fn transaction_that_failed_on_chain_marks_the_proposal_failed() {
        let (config, mut proposal, digest) = signed_proposal();
        let network = network(move |step| {
            assert_eq!(step, Step::Lookup);
            let failure = ExecutionStatus::new_failure(ExecutionError::InsufficientGas, None);
            on_chain(digest, failure)
        })
        .await;
        let result = aggregate_and_submit(&network, &config, &mut proposal).await;
        assert!(result.is_err());
        assert!(matches!(proposal.status, ProposalStatus::Failed { .. }));
    }

    #[tokio::test]
    async fn dry_run_that_ends_in_an_error_keeps_the_proposal() {
        let (config, mut proposal, digest) = signed_proposal();
        let network = network(move |step| match step {
            Step::DryRun => {
                Reply::json(json!({ "errors": [{ "message": "object 0x1 is not available" }] }))
            }
            step => step.succeed(digest),
        })
        .await;
        let err = aggregate_and_submit(&network, &config, &mut proposal)
            .await
            .err()
            .unwrap();
        assert!(
            err.to_string().contains("object 0x1 is not available"),
            "{err}"
        );
        assert_eq!(proposal.status, ProposalStatus::Ready);
        assert_eq!(proposal.signatures.len(), 2);
    }

    #[tokio::test]
    async fn dry_run_result_with_an_error_makes_the_proposal_stale() {
        let (config, mut proposal, digest) = signed_proposal();
        let network = network(move |step| match step {
            Step::DryRun => Reply::json(dry_run(Some("InsufficientGas"))),
            step => step.succeed(digest),
        })
        .await;
        let result = aggregate_and_submit(&network, &config, &mut proposal).await;
        assert!(result.is_err());
        assert!(matches!(proposal.status, ProposalStatus::Stale { .. }));
    }

    /// Config and proposal of a committee written by v0.2.7, loaded from a copy of the store.
    fn fixture(name: &str) -> (MultisigConfig, TransactionProposal) {
        let fixtures = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/v0.2.7/multisig"
        );
        let dir = tempfile::tempdir().unwrap();
        let store = MultisigStore::open_at(dir.path().to_path_buf()).unwrap();
        for sub in ["", "proposals"] {
            for entry in std::fs::read_dir(format!("{fixtures}/{sub}")).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    let target = dir.path().join(sub).join(path.file_name().unwrap());
                    std::fs::copy(&path, target).unwrap();
                }
            }
        }
        let config = store.load_config(name).unwrap();
        let mut proposals = store
            .list_proposals_for(&config.address().to_string())
            .unwrap();
        (config, proposals.remove(0))
    }

    async fn submit(config: &MultisigConfig, proposal: &mut TransactionProposal) -> Result<()> {
        let tx: Transaction = bcs::from_bytes(&proposal.tx_bytes).unwrap();
        let digest = tx.digest();
        let network = network(move |step| step.succeed(digest)).await;
        aggregate_and_submit(&network, config, proposal)
            .await
            .map(|_| ())
    }

    #[tokio::test]
    async fn mixed_committee_is_ready_when_everyone_has_signed() {
        let (config, mut proposal) = fixture("mixed");
        assert_eq!(proposal.status, ProposalStatus::Ready);
        assert_eq!(proposal.signatures.len(), 2);

        update_proposal_status(&config.committee, &mut proposal);
        assert_eq!(proposal.status, ProposalStatus::Pending);
        let needed = config.still_needed(&proposal);
        assert!(needed.ends_with("Missing: Erin."), "{needed}");
        let err = submit(&config, &mut proposal).await.unwrap_err();
        assert_eq!(err.to_string(), needed);

        let last: crate::multisig::SignatureFile =
            serde_json::from_str(include_str!("../../tests/fixtures/v0.2.7/mixed.jota-sig"))
                .unwrap();
        let last = SignatureEntry {
            public_key: last.public_key,
            signature: last.signature,
            signed_at: last.signed_at,
        };
        assert_eq!(
            merge_signatures(&config.committee, &mut proposal, &[last]).unwrap(),
            1
        );
        assert_eq!(proposal.status, ProposalStatus::Ready);
        submit(&config, &mut proposal).await.unwrap();
        assert!(matches!(proposal.status, ProposalStatus::Submitted { .. }));
    }

    #[tokio::test]
    async fn other_committees_are_ready_at_the_threshold() {
        let (config, mut proposal) = fixture("secp");
        assert_eq!(proposal.signatures.len(), 2);
        update_proposal_status(&config.committee, &mut proposal);
        assert_eq!(proposal.status, ProposalStatus::Ready);
        submit(&config, &mut proposal).await.unwrap();

        let (config, mut proposal) = fixture("ed25519");
        assert_eq!(proposal.signatures.len(), 1);
        update_proposal_status(&config.committee, &mut proposal);
        assert_eq!(proposal.status, ProposalStatus::Pending);
        assert_eq!(
            config.still_needed(&proposal),
            "Need 1 more weight to meet threshold."
        );
    }

    #[test]
    fn closed_proposals_keep_their_status() {
        let (config, mut proposal) = fixture("mixed");
        for status in [
            ProposalStatus::Submitted { digest: "x".into() },
            ProposalStatus::Failed { reason: "x".into() },
            ProposalStatus::Stale { reason: "x".into() },
            ProposalStatus::Cancelled,
        ] {
            proposal.status = status.clone();
            update_proposal_status(&config.committee, &mut proposal);
            assert_eq!(proposal.status, status);
        }
    }
}
