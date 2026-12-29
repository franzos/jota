//! A GraphQL server on localhost that answers from a closure.

use std::sync::Arc;
use std::time::Duration;

use base64ct::{Base64, Encoding};
use iota_sdk::types::{
    ExecutionStatus, GasCostSummary, TransactionDigest, TransactionEffects, TransactionEffectsV1,
    Version,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub(crate) struct Reply {
    pub status: u16,
    pub header: Option<(&'static str, &'static str)>,
    pub body: String,
    pub delay: Duration,
}

impl Reply {
    pub fn json(body: Value) -> Self {
        Self {
            status: 200,
            header: None,
            body: body.to_string(),
            delay: Duration::ZERO,
        }
    }

    /// An answer that says every client is too old.
    pub fn outdated_client() -> Self {
        Self {
            header: Some(("x-iota-sdk-graphql-client-version-min", "999.0.0")),
            ..Self::json(json!({ "data": {} }))
        }
    }
}

/// What a request made while submitting a transaction is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Lookup,
    DryRun,
    Objects,
    Submit,
    Finality,
}

impl Step {
    pub fn of(request: &Value) -> Self {
        match request["operationName"].as_str() {
            Some("TransactionBlockEffectsQueryFragment") => Self::Lookup,
            Some("DryRunQueryFragment") => Self::DryRun,
            Some("ExecuteTransactionQueryFragment") => Self::Submit,
            Some("TransactionBlockCheckpointQueryFragment") => Self::Finality,
            None if request["variables"]["keys"].is_array() => Self::Objects,
            other => panic!("unexpected request {other:?}"),
        }
    }

    /// The answer when everything goes well, for a transaction that isn't on chain yet.
    pub fn succeed(self, digest: TransactionDigest) -> Reply {
        Reply::json(match self {
            Self::Lookup => json!({ "data": { "transactionBlock": null } }),
            Self::DryRun => dry_run(None),
            Self::Objects => json!({ "data": { "objects": { "nodes": [] } } }),
            Self::Submit => json!({ "data": { "executeTransactionBlock": {
                "effects": { "bcs": effects_bcs(digest, ExecutionStatus::Success) },
            }}}),
            Self::Finality => json!({ "data": { "transactionBlock": {
                "effects": { "checkpoint": { "sequenceNumber": 1, "digest": digest.to_string() } },
            }}}),
        })
    }
}

pub(crate) fn dry_run(error: Option<&str>) -> Value {
    json!({ "data": { "dryRunTransactionBlock": {
        "error": error,
        "results": null,
        "transaction": null,
        "suggestedGasPrice": null,
    }}})
}

/// The answer to [`Step::Lookup`] for a transaction that's already on chain.
pub(crate) fn on_chain(digest: TransactionDigest, status: ExecutionStatus) -> Reply {
    Reply::json(json!({ "data": { "transactionBlock": {
        "effects": { "bcs": effects_bcs(digest, status) },
    }}}))
}

fn effects_bcs(digest: TransactionDigest, status: ExecutionStatus) -> String {
    let effects = TransactionEffects::V1(Box::new(TransactionEffectsV1 {
        status,
        epoch: 1,
        gas_cost_summary: GasCostSummary::new(1000, 1000, 500, 300, 0),
        transaction_digest: digest,
        gas_object_index: None,
        events_digest: None,
        dependencies: vec![],
        lamport_version: Version::from(1),
        changed_objects: vec![],
        unchanged_shared_objects: vec![],
        auxiliary_data_digest: None,
    }));
    Base64::encode_string(&bcs::to_bytes(&effects).unwrap())
}

/// Start the server and return its URL. `handler` gets the request's JSON body.
pub(crate) async fn serve<F>(handler: F) -> String
where
    F: Fn(&Value) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = handler.clone();
            tokio::spawn(async move {
                let Some(request) = read_request(&mut stream).await else {
                    return;
                };
                let reply = handler(&request);
                tokio::time::sleep(reply.delay).await;
                let header = reply
                    .header
                    .map(|(name, value)| format!("{name}: {value}\r\n"))
                    .unwrap_or_default();
                let response = format!(
                    "HTTP/1.1 {} Test\r\ncontent-length: {}\r\n{header}connection: close\r\n\r\n{}",
                    reply.status,
                    reply.body.len(),
                    reply.body
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    url
}

async fn read_request(stream: &mut TcpStream) -> Option<Value> {
    let mut request = Vec::new();
    loop {
        if stream.read_buf(&mut request).await.ok()? == 0 {
            return None;
        }
        let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))?
            .trim()
            .parse()
            .ok()?;
        let body = &request[end + 4..];
        if body.len() >= length {
            return serde_json::from_slice(&body[..length]).ok();
        }
    }
}
