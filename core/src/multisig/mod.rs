pub mod formats;
pub mod signing;
pub mod store;

pub use formats::{MultisigFile, ProposalFile, SignatureFile};
pub use signing::{
    aggregate_and_submit, build_transfer, compute_tx_digest, describe_transaction,
    format_timestamp, merge_signatures, sign_proposal, timestamp_now, update_proposal_status,
    validate_signature, TransactionDescription,
};
pub use store::MultisigStore;

use crate::wallet::Network;
use iota_sdk::types::{
    Address, Ed25519PublicKey, MultisigCommittee, MultisigMemberSignature, PublicKey,
};
use serde::{Deserialize, Serialize};

/// Refusal of a new member's key that isn't Ed25519.
pub const ED25519_ONLY: &str = "Only Ed25519 keys can join. Your own key is Ed25519, and once key types are mixed the network wants every member's signature, whatever the threshold.";

/// Note on a committee that mixes Ed25519 with other key types.
pub const MIXED_COMMITTEE: &str = "Mixed key types: the network only accepts transactions that every member has signed, whatever the threshold.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultisigConfig {
    pub name: String,
    pub committee: MultisigCommittee,
    pub labels: Vec<String>,
    pub network: Network,
    pub my_key: Option<PublicKey>,
}

impl MultisigConfig {
    pub fn address(&self) -> Address {
        self.committee.derive_address()
    }

    /// The config a proposal belongs to.
    pub fn find<'a>(configs: &'a [Self], proposal: &TransactionProposal) -> Option<&'a Self> {
        configs.iter().find(|c| {
            c.address()
                .to_string()
                .eq_ignore_ascii_case(&proposal.multisig_address)
        })
    }

    /// What's missing before `proposal` can be submitted.
    pub fn still_needed(&self, proposal: &TransactionProposal) -> String {
        let has_signed = |key| proposal.signatures.iter().any(|s| &s.member_key == key);
        let (signed, missing): (Vec<_>, Vec<_>) = self
            .committee
            .members()
            .iter()
            .enumerate()
            .partition(|(_, m)| has_signed(m.public_key()));
        if self.committee.is_mixed_ed25519() {
            let labels: Vec<_> = missing
                .iter()
                .map(|(i, _)| self.labels.get(*i).map_or("?", String::as_str))
                .collect();
            return format!(
                "Every member has to sign, the key types are mixed. Missing: {}.",
                labels.join(", ")
            );
        }
        let weight: u16 = signed.iter().map(|(_, m)| u16::from(m.weight())).sum();
        format!(
            "Need {} more weight to meet threshold.",
            self.committee.threshold().saturating_sub(weight)
        )
    }

    /// Try to identify which committee member belongs to the local signer.
    /// Returns `true` if a matching Ed25519 member was found and `my_key` was set.
    pub fn detect_my_key(&mut self, signer_public_key_bytes: &[u8]) -> bool {
        let Ok(bytes) = <[u8; 32]>::try_from(signer_public_key_bytes) else {
            return false;
        };
        let pk = Ed25519PublicKey::new(bytes);
        let member_pk = PublicKey::Ed25519(pk);
        if self
            .committee
            .members()
            .iter()
            .any(|m| m.public_key() == &member_pk)
        {
            self.my_key = Some(member_pk);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionProposal {
    pub tx_digest: String,
    pub multisig_address: String,
    pub tx_bytes: Vec<u8>,
    pub proposer: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub signatures: Vec<CollectedSignature>,
    pub status: ProposalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectedSignature {
    pub member_key: PublicKey,
    pub signature: MultisigMemberSignature,
    pub signed_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProposalStatus {
    Pending,
    Ready,
    Submitted { digest: String },
    Failed { reason: String },
    Stale { reason: String },
    Cancelled,
}
