//! Domain error type for wallet operations.

use iota_sdk::graphql_client::GraphQLError;
use iota_sdk::transaction_builder::TransactionBuilderError;
use thiserror::Error;

use crate::wallet_file::WalletFileError;

/// Typed error enum for wallet operations, allowing callers to match on
/// specific failure modes instead of inspecting opaque `anyhow::Error` messages.
#[derive(Debug, Error)]
pub enum WalletError {
    /// Insufficient balance for the requested operation.
    #[error("{0}")]
    InsufficientBalance(String),

    /// Invalid recipient address or name resolution failure.
    #[error("{0}")]
    InvalidRecipient(String),

    /// Invalid amount, token not found, or ambiguous token alias.
    #[error("{0}")]
    InvalidAmount(String),

    /// Network or RPC communication failure.
    #[error("{0}")]
    Network(String),

    /// The server only accepts newer SDK versions.
    #[error("This version of jota is too old for this network. Update jota.")]
    OutdatedClient,

    /// The submission failed in a way that doesn't tell whether the transaction was executed.
    #[error("Transaction {digest} was submitted, but its outcome is unknown: {cause}. Check it in the explorer before sending again.")]
    OutcomeUnknown { digest: String, cause: String },

    /// Storage or cache error (SQLite, file I/O).
    #[error("{0}")]
    Storage(String),

    /// Hardware wallet (Ledger) communication or signing error.
    #[error("{0}")]
    HardwareWallet(String),

    /// Signing or key derivation error.
    #[error("{0}")]
    Signing(String),

    /// Wallet file encryption, decryption, or persistence error.
    #[error(transparent)]
    WalletFile(#[from] WalletFileError),

    /// Invalid wallet state or configuration.
    #[error("{0}")]
    InvalidState(String),

    /// Unexpected error from internal subsystems.
    #[error(transparent)]
    Other(anyhow::Error),
}

impl From<anyhow::Error> for WalletError {
    fn from(err: anyhow::Error) -> Self {
        err.downcast().unwrap_or_else(Self::Other)
    }
}

/// Add `context` to an SDK error, or turn it into [`WalletError::OutdatedClient`].
pub(crate) fn sdk_error<E, C>(err: E, context: C) -> anyhow::Error
where
    E: std::error::Error + Send + Sync + 'static,
    C: std::fmt::Display + Send + Sync + 'static,
{
    let source: &(dyn std::error::Error + 'static) = &err;
    // The builder's variant is transparent, so the client error isn't in its source chain.
    let source = match source.downcast_ref() {
        Some(TransactionBuilderError::Client(inner)) => inner.as_ref(),
        _ => source,
    };
    if let Some(GraphQLError::OutdatedClient { .. }) = source.downcast_ref() {
        return WalletError::OutdatedClient.into();
    }
    anyhow::Error::new(err).context(context)
}

/// Alias for `std::result::Result<T, WalletError>`.
pub type Result<T> = std::result::Result<T, WalletError>;
