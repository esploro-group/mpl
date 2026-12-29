//! regulog proof records for proxied tool calls.
//!
//! When `mpl.proof_records_dir` is set, the proxy writes one `mpl.interaction`
//! record per MCP `tools/call` it sees, as `<proof_id>.json` in that directory
//! (regulog's `write_proof` layout). Each file can be checked with
//! `mpl verify-record` or `regulog verify-record`. Off by default.
//!
//! `inputs.actor` comes from the shared actor source ([`super::actor`]), the
//! same one the closegate gate sends as `X-Actor-Id`. `verdict.closegate` holds
//! the gate's decision ([`super::GateOutcome`]) for gated calls, forwarded or
//! blocked. `verdict.regulus` holds regulus's decision (kill switch, policy,
//! redaction counts); with regulus on, `inputs.redacted_arguments` holds the
//! redacted copy of the arguments, and the raw arguments are only hashed.
//! The record's `record_sha256` goes on the regulus `tool_execution` audit
//! event, so the two chains point at each other.
//!
//! Fails closed: if the directory cannot be created the proxy does not start, and
//! if a record cannot be written the client gets an `E-PROOF-RECORD` error instead
//! of the tool result.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::{json, Value};
use tracing::{debug, error};

use mpl_core::proof_record::{
    canonical_json_value, evaluated_at_now, interaction_record, new_proof_id, sha256_hex,
    write_proof, CanonValue, ContractResult, InteractionInputs, InteractionVerdict,
    PROOF_ID_PREFIX, RECORD_HASH_FIELD,
};

use super::closegate::{message_of, ClosegateDecision};
use super::regulus::MASK;
use super::GateOutcome;
use crate::config::{ProxyConfig, ProxyMode};
use crate::proxy::{ProxyState, ValidationResult};

/// Error code returned when a configured record cannot be written.
pub const E_PROOF_RECORD: &str = "E-PROOF-RECORD";

/// Writes `mpl.interaction` records to a directory.
#[derive(Debug, Clone)]
pub struct ProofRecorder {
    dir: PathBuf,
    server: String,
    contracts_digest: String,
}

/// What came back from upstream, if the call was forwarded.
pub struct UpstreamOutcome<'a> {
    pub status: u16,
    pub body: &'a [u8],
}

/// One call, as the proxy hands it to [`ProofRecorder::record_tool_call`].
pub struct CallRecord<'a> {
    /// The request body as received. Its arguments are only hashed.
    pub payload: &'a Value,
    /// The regulus-redacted copy of the body, written as `redacted_arguments`.
    pub redacted_payload: Option<&'a Value>,
    pub validation: Option<&'a ValidationResult>,
    /// Validation errors to write instead of the raw ones (redacted by regulus).
    pub errors: Option<Vec<String>>,
    pub gate: Option<&'a GateOutcome>,
    /// What came back from upstream; `None` when the call was not forwarded.
    pub upstream: Option<UpstreamOutcome<'a>>,
}

impl<'a> CallRecord<'a> {
    /// A call with only its body: not validated, not gated, not forwarded.
    pub fn new(payload: &'a Value) -> Self {
        Self {
            payload,
            redacted_payload: None,
            validation: None,
            errors: None,
            gate: None,
            upstream: None,
        }
    }
}

impl ProofRecorder {
    /// Build the recorder if `mpl.proof_records_dir` is set; `Ok(None)` otherwise.
    pub fn from_config(config: &ProxyConfig) -> anyhow::Result<Option<Self>> {
        let Some(dir) = config.mpl.proof_records_dir.as_deref() else {
            return Ok(None);
        };
        let dir = mpl_core::util::expand_tilde(dir);
        std::fs::create_dir_all(&dir).map_err(|e| {
            anyhow::anyhow!(
                "cannot create proof record directory {}: {e}",
                dir.display()
            )
        })?;
        Ok(Some(Self {
            dir,
            server: config.transport.upstream.clone(),
            contracts_digest: contracts_digest(config)?,
        }))
    }

    /// The directory records are written to.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The digest written under `rule_pack_digests["mpl.contracts"]`.
    pub fn contracts_digest(&self) -> &str {
        &self.contracts_digest
    }

    /// Write a record if the call is an MCP `tools/call`. Returns the file
    /// written and its `record_sha256`.
    pub fn record_tool_call(
        &self,
        call: CallRecord<'_>,
        actor: Option<String>,
    ) -> anyhow::Result<Option<(PathBuf, String)>> {
        let rpc = message_of(call.payload);
        if rpc.get("method").and_then(Value::as_str) != Some("tools/call") {
            return Ok(None);
        }
        let params = rpc.get("params").cloned().unwrap_or(Value::Null);
        let redacted_arguments = call.redacted_payload.map(|p| {
            message_of(p)
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or(Value::Null)
        });
        let inputs = InteractionInputs {
            protocol: "mcp".into(),
            method: "tools/call".into(),
            tool: params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            server: self.server.clone(),
            actor,
            request_id: rpc.get("id").cloned(),
            // Only hashed (arguments_sha256, arguments_semantic_hash), never written.
            arguments: params.get("arguments").cloned().unwrap_or(json!({})),
            redacted_arguments,
        };
        let validation = call.validation;
        let errors = call
            .errors
            .unwrap_or_else(|| validation.map(|v| v.errors.clone()).unwrap_or_default());
        let contract = match validation {
            Some(v) => ContractResult {
                checked: true,
                stype: v.stype.clone(),
                valid: v.valid,
                schema_valid: v.schema_valid,
                qom_passed: v.qom_passed,
                profile: v.profile_used.clone(),
                errors,
            },
            None => ContractResult {
                valid: true,
                schema_valid: true,
                qom_passed: true,
                ..Default::default()
            },
        };
        let mut qom_scores = Vec::new();
        if let Some(v) = validation {
            qom_scores.push(("sf".to_string(), if v.schema_valid { 1.0 } else { 0.0 }));
            if let Some(ic) = v.ic_score {
                qom_scores.push(("ic".to_string(), ic));
            }
        }
        let upstream = call.upstream;
        let gate = call.gate;
        let verdict = InteractionVerdict {
            contract,
            qom_scores,
            forwarded: upstream.is_some(),
            upstream_status: upstream.as_ref().map(|u| u.status),
            response_sha256: upstream.as_ref().map(|u| response_sha256(u.body)),
            closegate: gate
                .and_then(|g| g.closegate.as_ref())
                .map(closegate_verdict),
            regulus: gate
                .and_then(|g| g.regulus.as_ref())
                .map(serde_json::to_value)
                .transpose()?,
        };
        let mut record = interaction_record(
            &new_proof_id(PROOF_ID_PREFIX),
            &evaluated_at_now(),
            &inputs,
            &verdict,
            &self.contracts_digest,
        )?;
        let path = write_proof(&mut record, &self.dir)?;
        let hash = record
            .get(RECORD_HASH_FIELD)
            .and_then(CanonValue::as_str)
            .unwrap_or_default()
            .to_string();
        debug!("Wrote proof record {}", path.display());
        Ok(Some((path, hash)))
    }
}

/// `verdict.closegate`: the gate's decision with a fixed set of fields (nulls
/// included), so every record has the same shape. `decided_by` is `mpl` when mpl
/// blocked the call on its own (gate unreachable, bad answer, no actor).
fn closegate_verdict(d: &ClosegateDecision) -> Value {
    json!({
        "decision": d.decision,
        "decided_by": d.decided_by,
        "reason": d.reason,
        "rule_source": d.rule_source,
        "audit_id": d.audit_id,
        "request_id": d.request_id,
        "tool_name": d.tool_name,
    })
}

/// SHA-256 of the canonical JSON of a response body, or of its bytes if it is not JSON.
fn response_sha256(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| canonical_json_value(&v).ok())
        .map(|c| sha256_hex(c.as_bytes()))
        .unwrap_or_else(|| sha256_hex(body))
}

/// Digest of the contract set in force: the SHA-256 of the canonical JSON of
/// `{"files": {<path under registry/stypes>: <sha256 of file>}, "mode", "required_profile",
/// "enforce_schema", "enforce_assertions", "registry"}`. Recomputable with
/// regulog's `canonical_json` from the same registry checkout.
pub fn contracts_digest(config: &ProxyConfig) -> anyhow::Result<String> {
    let mut files = BTreeMap::new();
    let stypes = Path::new(&config.mpl.registry).join("stypes");
    if stypes.is_dir() {
        hash_tree(&stypes, &stypes, &mut files)?;
    }
    let mode = match config.mpl.mode {
        ProxyMode::Transparent => "transparent",
        ProxyMode::Strict => "strict",
    };
    let set = json!({
        "registry": if stypes.is_dir() { Value::Null } else { json!(config.mpl.registry) },
        "files": files,
        "mode": mode,
        "required_profile": config.mpl.required_profile,
        "enforce_schema": config.mpl.enforce_schema,
        "enforce_assertions": config.mpl.enforce_assertions,
    });
    Ok(sha256_hex(canonical_json_value(&set)?.as_bytes()))
}

fn hash_tree(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            hash_tree(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)?
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(rel, sha256_hex(&std::fs::read(&path)?));
        }
    }
    Ok(())
}

impl ProxyState {
    /// Write the proof record for this call if records are configured, and
    /// return its `record_sha256` (for the regulus audit event). On failure
    /// returns the error response to send instead (fail closed).
    ///
    /// With regulus configured, validation errors are written only redacted:
    /// callers pass the redacted copies in `call.errors`, and any call without
    /// them gets each error masked.
    pub(crate) fn persist_proof_record(
        &self,
        headers: &HeaderMap,
        mut call: CallRecord<'_>,
    ) -> Result<Option<String>, Response<Body>> {
        let Some(recorder) = self.proof_recorder.as_ref() else {
            return Ok(None);
        };
        if self.regulus.is_some() && call.errors.is_none() {
            call.errors = call
                .validation
                .map(|v| v.errors.iter().map(|_| MASK.to_string()).collect());
        }
        let actor = self.actor.resolve(headers);
        match recorder.record_tool_call(call, actor) {
            Ok(written) => Ok(written.map(|(_, hash)| hash)),
            Err(e) => {
                error!("Failed to write proof record: {e}");
                let body = json!({
                    "error": E_PROOF_RECORD,
                    "message": "The proxy is configured to keep a proof record of every tool call and could not write this one",
                });
                Err(Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("static response"))
            }
        }
    }
}
