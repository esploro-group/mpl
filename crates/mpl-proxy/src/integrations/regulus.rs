//! regulus control plane: kill switch, policy check and PII redaction.
//!
//! When the proxy config has a `regulus:` section, every MCP `tools/call` goes
//! through the regulus control plane (`regulus-server serve`), using the
//! contract in regulus `documentation/docs/reference/control-plane-api.md` and
//! `platform/server/regulus-server/src/main/resources/openapi.yaml`:
//!
//! 1. Before forwarding: `POST /v1/check` with phase `tool`, the tool name as
//!    `target` and the arguments as `args` (kill switch, identity expiry,
//!    policy). Anything but `allow` goes back to the agent as an `isError`
//!    tool result with regulus's message and clause; `halt` also ends the MCP
//!    session.
//! 2. After the upstream answers: the string values of the tool arguments, of
//!    the result and of any validation errors go through a redaction check,
//!    so the QoM event log, the learning samples and the interaction record
//!    hold redacted text. The upstream always receives the real arguments.
//! 3. `POST /v1/audit/events` with type `tool_execution`, the argument names
//!    only and `arguments_sha256` over the original arguments.
//!
//! Every failure fails closed, as the contract requires: an unreachable
//! server, a timeout, any status other than 200 and an unreadable body all
//! count as a block.
//!
//! **Redaction phase.** The control-plane API redacts `texts` only in the
//! `model` and `model_output` phases; there is no phase for tool arguments and
//! tool results. `model` would also run policy and model-risk tiering against
//! a tool name as if it were a model id, so the proxy uses `model_output`, the
//! only redaction-only phase, without a `target`. The gap is tracked in
//! esploro-group/regulus#411; [`REDACTION_PHASE`] is the one place to change
//! when regulus adds a tool phase.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tracing::{error, warn};

use super::closegate::{message_of, rpc_of, Rpc};

/// Default control-plane URL, the same as the regulus Python client.
pub const DEFAULT_URL: &str = "http://127.0.0.1:8787";
/// Environment variable that holds the bearer token by default.
pub const DEFAULT_TOKEN_ENV: &str = "REGULUS_SERVER_TOKEN";
/// Default per-request timeout, the same as the regulus Python client (5 s).
pub const DEFAULT_TIMEOUT_MS: u64 = 5000;
/// `control` of a fail-closed decision made by the adapter itself.
pub const ADAPTER_CONTROL: &str = "regulus-adapter";
/// `code` of a fail-closed decision made by the adapter itself.
pub const UNREACHABLE: &str = "control_plane_unreachable";
/// Phase for the kill switch and policy check before a tool call.
pub const TOOL_PHASE: &str = "tool";
/// Phase used to redact tool arguments and results (see the module docs).
pub const REDACTION_PHASE: &str = "model_output";
/// What a stored string becomes when redaction could not be done.
pub const MASK: &str = "[REDACTED]";
/// Response header carrying the regulus decision for a refused call.
pub const HEADER_DECISION: &str = "X-MPL-Regulus-Decision";
/// The MCP streamable HTTP session header.
pub const SESSION_HEADER: &str = "mcp-session-id";
/// Sent as `identity_expires_at` when the configured value cannot be parsed.
const UNPARSEABLE_EXPIRY: &str = "1970-01-01T00:00:00Z";

fn default_url() -> String {
    DEFAULT_URL.to_string()
}

fn default_token_env() -> String {
    DEFAULT_TOKEN_ENV.to_string()
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

/// The `regulus:` section of the proxy config. The integration is off when
/// the section is absent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RegulusConfig {
    /// Control-plane base URL (`http://` or `https://`).
    #[serde(default = "default_url")]
    pub url: String,
    /// Name of the environment variable holding the bearer token. The token
    /// itself never goes in the config file.
    #[serde(default = "default_token_env")]
    pub token_env: String,
    /// The `CallContext` sent with every check and audit event.
    #[serde(default)]
    pub context: CallContext,
    /// Per-request timeout in milliseconds.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for RegulusConfig {
    fn default() -> Self {
        Self {
            url: default_url(),
            token_env: default_token_env(),
            context: CallContext::default(),
            timeout_ms: default_timeout_ms(),
        }
    }
}

/// `CallContext`: who is calling and why. Every field is optional; the names
/// match the control-plane API exactly.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CallContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// ISO 8601 date-time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
}

/// A `CheckResponse` decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Allow,
    Block,
    RequireConfirmation,
    Halt,
}

impl DecisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DecisionKind::Allow => "allow",
            DecisionKind::Block => "block",
            DecisionKind::RequireConfirmation => "require_confirmation",
            DecisionKind::Halt => "halt",
        }
    }
}

/// The answer to `POST /v1/check` (`CheckResponse`). Parsing is strict: a
/// shape that does not match is an unreadable answer and fails closed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub decision: DecisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub texts: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub redactions: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<Map<String, Value>>,
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

impl Decision {
    /// Parse a `CheckResponse` body. Only a JSON object is accepted (serde
    /// would also take a JSON array in field order).
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        match serde_json::from_slice::<Value>(bytes) {
            Ok(v @ Value::Object(_)) => serde_json::from_value(v).map_err(|e| e.to_string()),
            Ok(_) => Err("a decision must be a JSON object".to_string()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn allowed(&self) -> bool {
        self.decision == DecisionKind::Allow
    }

    /// The fail-closed decision used when the control plane cannot answer.
    pub fn unreachable(why: &str) -> Self {
        Self::adapter_block(
            UNREACHABLE,
            format!("The Regulus control plane could not be reached ({why}); failing closed."),
        )
    }

    /// A block decided by the proxy itself, not by the control plane.
    pub fn adapter_block(code: &str, reason: String) -> Self {
        Self {
            decision: DecisionKind::Block,
            control: Some(ADAPTER_CONTROL.to_string()),
            code: Some(code.to_string()),
            message: Some(format!(
                "Regulus blocked this call ({ADAPTER_CONTROL}: {code}). {reason}"
            )),
            reason: Some(reason),
            clause: None,
            texts: Vec::new(),
            redactions: BTreeMap::new(),
            audit: None,
        }
    }

    /// The refusal text for the agent: regulus's message, then the clause.
    pub fn refusal_message(&self) -> String {
        let base = match &self.message {
            Some(m) if !m.is_empty() => m.clone(),
            _ => format!(
                "Regulus blocked this call ({}: {}). {}",
                self.control.as_deref().unwrap_or("regulus"),
                self.code.as_deref().unwrap_or("refused"),
                self.reason.as_deref().unwrap_or("")
            )
            .trim()
            .to_string(),
        };
        match &self.clause {
            Some(clause) if !clause.is_empty() && !base.contains(clause.as_str()) => {
                format!("{base} ({clause})")
            }
            _ => base,
        }
    }

    /// The structured part of a refused tool result, the same shape as the
    /// regulus Python and Java adapters.
    pub fn as_tool_result(&self) -> Value {
        let mut detail = json!({
            "decision": self.decision.as_str(),
            "control": self.control,
            "code": self.code,
        });
        if let Some(reason) = &self.reason {
            detail["reason"] = json!(reason);
        }
        if let Some(clause) = &self.clause {
            detail["clause"] = json!(clause);
        }
        json!({ "error": self.refusal_message(), "regulus": detail })
    }
}

/// A `tools/call` the control plane allowed.
#[derive(Debug, Clone)]
pub struct ToolCall {
    /// JSON-RPC request id.
    pub id: Value,
    /// Tool name (`params.name`).
    pub name: String,
    /// Session and actor of the request.
    pub meta: CallMeta,
    /// The `tool` phase decision (always `allow` here).
    pub check: Decision,
    /// SHA-256 over the canonical JSON of the original `params.arguments`.
    pub arguments_sha256: String,
    /// Argument names, sorted.
    pub argument_names: Vec<String>,
}

/// Who sent a request: the MCP session id and the shared actor
/// (`integrations::actor`, the same one closegate and the proof record use).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallMeta {
    pub session: Option<String>,
    pub actor: Option<String>,
}

impl CallMeta {
    /// The session from the `Mcp-Session-Id` header, plus the given actor.
    pub fn from_headers(headers: &HeaderMap, actor: Option<String>) -> Self {
        Self {
            session: headers
                .get(SESSION_HEADER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            actor,
        }
    }
}

/// What regulus decided for one call, as stored with the call (QoM event log,
/// response extensions, interaction record). Holds no argument or result text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RegulusDecision {
    /// The `tool` phase decision: `allow`, `block`, `require_confirmation`, `halt`.
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    /// Where the `tool` check sits on the regulus audit chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_audit: Option<Map<String, Value>>,
    /// SHA-256 over the canonical JSON of the original arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_sha256: Option<String>,
    /// Redaction counts by pattern name, for what was stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub redactions: BTreeMap<String, i64>,
    /// Where the `tool_execution` event sits on the regulus audit chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_audit: Option<Map<String, Value>>,
}

impl RegulusDecision {
    fn from_check(d: &Decision) -> Self {
        Self {
            decision: d.decision.as_str().to_string(),
            control: d.control.clone(),
            code: d.code.clone(),
            clause: d.clause.clone(),
            check_audit: d.audit.clone(),
            ..Default::default()
        }
    }
}

/// What the proxy does with a request before forwarding it.
pub enum PreCall {
    /// Not a tool call: forward unchanged.
    Pass,
    /// An allowed tool call: forward, then redact and audit.
    Proceed(Box<ToolCall>),
    /// Refused: send this response and do not forward.
    Respond(Box<Refused>),
}

/// A request regulus (or the proxy for it) refused.
pub struct Refused {
    /// `None` when no check was made (halted session, batch).
    pub decision: Option<RegulusDecision>,
    pub response: Response<Body>,
}

impl PreCall {
    fn refused(decision: Option<RegulusDecision>, response: Response<Body>) -> Self {
        PreCall::Respond(Box::new(Refused { decision, response }))
    }
}

/// The copies of a tool call that may be stored.
#[derive(Debug, Clone)]
pub struct StoredCall {
    /// The JSON-RPC request with argument strings redacted.
    pub payload: Value,
    /// The upstream response with result strings redacted.
    pub response: Option<Value>,
    /// Validation errors, redacted.
    pub errors: Vec<String>,
    /// Redaction counts by pattern name.
    pub redactions: BTreeMap<String, i64>,
    /// `None` when redaction succeeded. Otherwise the fail-closed decision:
    /// every string in the stored copies is then [`MASK`].
    pub refusal: Option<Decision>,
}

/// The regulus part of the per-call outcome handed to later steps (the
/// interaction record reads the redacted copies and `arguments_sha256`).
#[derive(Debug, Clone)]
pub struct RegulusOutcome {
    pub call: ToolCall,
    pub stored: StoredCall,
}

impl ToolCall {
    /// The summary that goes on `GateOutcome.regulus` before the call is forwarded.
    pub fn summary(&self) -> RegulusDecision {
        RegulusDecision {
            arguments_sha256: Some(self.arguments_sha256.clone()),
            ..RegulusDecision::from_check(&self.check)
        }
    }
}

impl RegulusOutcome {
    /// The summary that goes on `GateOutcome.regulus` after redaction (and
    /// after the audit event, when `execution_audit` is given).
    pub fn decision(&self, execution_audit: Option<Map<String, Value>>) -> RegulusDecision {
        RegulusDecision {
            redactions: self.stored.redactions.clone(),
            execution_audit,
            ..self.call.summary()
        }
    }
}

/// A configured regulus control plane.
pub struct RegulusControl {
    base_url: String,
    context: CallContext,
    http: reqwest::Client,
    halted: Mutex<HashSet<String>>,
}

impl RegulusControl {
    /// Build the client, reading the token from `config.token_env`.
    pub fn new(config: &RegulusConfig) -> anyhow::Result<Self> {
        let token = std::env::var(&config.token_env)
            .ok()
            .filter(|t| !t.is_empty());
        Self::with_token(config, token)
    }

    /// Build the client with an explicit token (tests).
    pub fn with_token(config: &RegulusConfig, token: Option<String>) -> anyhow::Result<Self> {
        let base_url = validate_url(&config.url)?;
        if config.timeout_ms == 0 {
            anyhow::bail!("regulus.timeout_ms must be a positive number of milliseconds");
        }
        let timeout = Duration::from_millis(config.timeout_ms);
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(token) = token {
            let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| anyhow::anyhow!("the regulus token is not a valid header value"))?;
            value.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        let http = reqwest::Client::builder()
            .connect_timeout(timeout)
            .timeout(timeout)
            .default_headers(headers)
            .build()?;
        let mut context = config.context.clone();
        if let Some(expiry) = &context.identity_expires_at {
            if chrono::DateTime::parse_from_rfc3339(expiry).is_err() {
                warn!(
                    "regulus.context.identity_expires_at is not an ISO 8601 date-time; \
                     sending {UNPARSEABLE_EXPIRY} so calls fail closed"
                );
                context.identity_expires_at = Some(UNPARSEABLE_EXPIRY.to_string());
            }
        }
        Ok(Self {
            base_url,
            context,
            http,
            halted: Mutex::new(HashSet::new()),
        })
    }

    /// The context for one call: the configured context, with the MCP session
    /// id as `session_id` and the resolved actor as `agent_name` when the
    /// config does not set them.
    fn context_for(&self, meta: &CallMeta) -> CallContext {
        let mut ctx = self.context.clone();
        if ctx.session_id.is_none() {
            ctx.session_id = meta.session.clone();
        }
        if ctx.agent_name.is_none() {
            ctx.agent_name = meta.actor.clone();
        }
        ctx
    }

    /// Whether a `halt` ended this session.
    pub fn is_halted(&self, session: &str) -> bool {
        self.halted
            .lock()
            .map(|h| h.contains(session))
            .unwrap_or(true)
    }

    fn halt(&self, session: &str) {
        if let Ok(mut h) = self.halted.lock() {
            h.insert(session.to_string());
        }
    }

    /// `POST /v1/check`. Never fails: every error becomes a fail-closed block.
    pub async fn check(
        &self,
        phase: &str,
        meta: &CallMeta,
        target: Option<&str>,
        texts: &[String],
        args: Option<&Value>,
    ) -> Decision {
        let mut body = json!({ "phase": phase, "context": self.context_for(meta) });
        if let Some(target) = target {
            body["target"] = json!(target);
        }
        if !texts.is_empty() {
            body["texts"] = json!(texts);
        }
        if let Some(args) = args {
            body["args"] = args.clone();
        }
        let url = format!("{}/v1/check", self.base_url);
        let response = match self.http.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                let why = if e.is_timeout() {
                    "timeout"
                } else {
                    "connection error"
                };
                error!(
                    "regulus control plane unreachable at {}: {}",
                    self.base_url, e
                );
                return Decision::unreachable(why);
            }
        };
        let status = response.status();
        if status != reqwest::StatusCode::OK {
            error!("regulus control plane answered {}", status.as_u16());
            return Decision::unreachable(&format!("HTTP {}", status.as_u16()));
        }
        let decision = match response.bytes().await {
            Ok(bytes) => match Decision::from_json(&bytes) {
                Ok(d) => d,
                Err(e) => {
                    error!("regulus control plane sent an unreadable answer: {}", e);
                    return Decision::unreachable("unreadable response");
                }
            },
            Err(e) => {
                let why = if e.is_timeout() {
                    "timeout"
                } else {
                    "unreadable response"
                };
                error!("regulus control plane answer could not be read: {}", e);
                return Decision::unreachable(why);
            }
        };
        if decision.allowed() && !texts.is_empty() && decision.texts.len() != texts.len() {
            return Decision::unreachable("redacted text count mismatch");
        }
        decision
    }

    /// `POST /v1/audit/events`. Returns the `AuditRef`, or the fail-closed
    /// decision when the event could not be recorded.
    pub async fn record(
        &self,
        meta: &CallMeta,
        event_type: &str,
        operation: &str,
        resource: Option<&str>,
        outcome: &str,
        details: Value,
    ) -> Result<Map<String, Value>, Box<Decision>> {
        let mut body = json!({
            "context": self.context_for(meta),
            "type": event_type,
            "operation": operation,
            "outcome": outcome,
        });
        if let Some(resource) = resource {
            body["resource"] = json!(resource);
        }
        if details.as_object().is_some_and(|d| !d.is_empty()) {
            body["details"] = details;
        }
        let url = format!("{}/v1/audit/events", self.base_url);
        let response = self.http.post(&url).json(&body).send().await.map_err(|e| {
            error!(
                "could not record {} on the regulus audit chain: {}",
                operation, e
            );
            Box::new(Decision::unreachable(if e.is_timeout() {
                "timeout"
            } else {
                "connection error"
            }))
        })?;
        let status = response.status();
        if status != reqwest::StatusCode::OK {
            error!(
                "could not record {} on the regulus audit chain: HTTP {}",
                operation,
                status.as_u16()
            );
            return Err(Box::new(Decision::unreachable(&format!(
                "HTTP {}",
                status.as_u16()
            ))));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| Box::new(Decision::unreachable("unreadable response")))?;
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(audit)) => Ok(audit),
            _ => Err(Box::new(Decision::unreachable("unreadable response"))),
        }
    }

    /// Step 1: decide what to do with a request before it is forwarded. A
    /// `tools/call` is found the way closegate finds it: the JSON-RPC message
    /// itself or the payload of an MPL envelope that wraps one.
    pub async fn before_forward(&self, payload: &Value, meta: CallMeta) -> PreCall {
        if let Some(s) = meta.session.as_deref() {
            if self.is_halted(s) {
                return PreCall::refused(None, session_ended_response(payload));
            }
        }

        let message = match rpc_of(payload) {
            Rpc::Unreadable(what) => {
                return PreCall::refused(
                    None,
                    batch_refused_response(&format!(
                        "{what} is refused while the regulus control plane is configured; \
                         send each tools/call as a JSON object."
                    )),
                );
            }
            Rpc::Batch(items) => {
                if items.into_iter().any(is_tool_call) {
                    return PreCall::refused(
                        None,
                        batch_refused_response(
                            "Batched tools/call requests are refused while the regulus control \
                             plane is configured; send each tools/call on its own.",
                        ),
                    );
                }
                return PreCall::Pass;
            }
            Rpc::Single(message) => message,
        };
        if !is_tool_call(message) {
            return PreCall::Pass;
        }
        let payload = message;

        let id = payload.get("id").cloned().unwrap_or(Value::Null);
        let params = payload.get("params");
        let name = params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let arguments = params
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));

        let Some(name) = name else {
            // A tools/call without a tool name cannot be checked: refuse it.
            let decision = Decision::adapter_block(
                "missing_tool_name",
                "tools/call has no params.name to check.".to_string(),
            );
            let summary = RegulusDecision::from_check(&decision);
            return PreCall::refused(Some(summary), refusal_response(&id, &decision));
        };

        let decision = self
            .check(TOOL_PHASE, &meta, Some(&name), &[], Some(&arguments))
            .await;
        if !decision.allowed() {
            if decision.decision == DecisionKind::Halt {
                if let Some(s) = meta.session.as_deref() {
                    self.halt(s);
                }
            }
            let summary = RegulusDecision::from_check(&decision);
            return PreCall::refused(Some(summary), refusal_response(&id, &decision));
        }

        let mut argument_names: Vec<String> = arguments
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        argument_names.sort();
        PreCall::Proceed(Box::new(ToolCall {
            id,
            name,
            meta,
            check: decision,
            arguments_sha256: arguments_sha256(&arguments),
            argument_names,
        }))
    }

    /// Step 4: the copies of the call that may be stored. Strings in
    /// `params` (except the tool name), in the response (except `jsonrpc`
    /// and `id`) and in `errors` are sent for redaction. If that fails, every
    /// string is masked instead and `refusal` says why.
    pub async fn redact_for_storage(
        &self,
        meta: &CallMeta,
        payload: &Value,
        response: Option<&Value>,
        errors: &[String],
    ) -> StoredCall {
        let mut texts = Vec::new();
        collect_request_strings(payload, &mut texts);
        let request_count = texts.len();
        if let Some(r) = response {
            collect_response_strings(r, &mut texts);
        }
        let response_count = texts.len() - request_count;
        texts.extend(errors.iter().cloned());

        let mut stored_payload = payload.clone();
        let mut stored_response = response.cloned();

        if texts.is_empty() {
            return StoredCall {
                payload: stored_payload,
                response: stored_response,
                errors: Vec::new(),
                redactions: BTreeMap::new(),
                refusal: None,
            };
        }

        let decision = self.check(REDACTION_PHASE, meta, None, &texts, None).await;

        if !decision.allowed() {
            if decision.decision == DecisionKind::Halt {
                if let Some(s) = meta.session.as_deref() {
                    self.halt(s);
                }
            }
            let mut masked = std::iter::repeat(MASK.to_string());
            write_request_strings(&mut stored_payload, &mut masked);
            if let Some(r) = stored_response.as_mut() {
                write_response_strings(r, &mut masked);
            }
            return StoredCall {
                payload: stored_payload,
                response: stored_response,
                errors: vec![MASK.to_string(); errors.len()],
                redactions: BTreeMap::new(),
                refusal: Some(decision),
            };
        }

        let mut redacted = decision.texts.into_iter();
        let mut request_part = redacted.by_ref().take(request_count);
        write_request_strings(&mut stored_payload, &mut request_part);
        let mut response_part = redacted.by_ref().take(response_count);
        if let Some(r) = stored_response.as_mut() {
            write_response_strings(r, &mut response_part);
        }
        StoredCall {
            payload: stored_payload,
            response: stored_response,
            errors: redacted.collect(),
            redactions: decision.redactions,
            refusal: None,
        }
    }

    /// Step 6: put the tool execution on the regulus audit chain, with the
    /// argument names only, `arguments_sha256` and, when an interaction
    /// record was written, its `record_sha256`.
    pub async fn record_tool_execution(
        &self,
        call: &ToolCall,
        outcome: &str,
        record_sha256: Option<&str>,
    ) -> Result<Map<String, Value>, Box<Decision>> {
        let mut details = json!({
            "argument_names": call.argument_names,
            "arguments_sha256": call.arguments_sha256,
        });
        if let Some(sha) = record_sha256 {
            details["record_sha256"] = json!(sha);
        }
        self.record(
            &call.meta,
            "tool_execution",
            "tool.call",
            Some(&call.name),
            outcome,
            details,
        )
        .await
    }
}

fn validate_url(raw: &str) -> anyhow::Result<String> {
    let url = raw.trim_end_matches('/').to_string();
    let parsed = reqwest::Url::parse(&url).map_err(|_| {
        anyhow::anyhow!("regulus.url must be an http:// or https:// URL, got {raw:?}")
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        anyhow::bail!("regulus.url must be an http:// or https:// URL, got {raw:?}");
    }
    Ok(url)
}

fn is_tool_call(v: &Value) -> bool {
    v.get("method").and_then(Value::as_str) == Some("tools/call")
}

/// Whether the request is (or batches, or wraps) a `tools/call`, without
/// asking regulus. A batch that cannot be read counts as one.
pub fn is_tool_call_request(payload: &Value) -> bool {
    match rpc_of(payload) {
        Rpc::Unreadable(_) => true,
        Rpc::Batch(items) => items.into_iter().any(is_tool_call),
        Rpc::Single(m) => is_tool_call(m),
    }
}

/// `success` unless the upstream reported an error for the call.
pub fn tool_outcome(status: u16, response: Option<&Value>) -> &'static str {
    let failed = !(200..300).contains(&status)
        || response.is_some_and(|r| {
            r.get("error").is_some()
                || r.pointer("/result/isError").and_then(Value::as_bool) == Some(true)
        });
    if failed {
        "failure"
    } else {
        "success"
    }
}

// ── string traversal (collect and write back in the same order) ─────────────

fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|i| collect_strings(i, out)),
        Value::Object(map) => map.values().for_each(|i| collect_strings(i, out)),
        _ => {}
    }
}

fn write_strings(v: &mut Value, it: &mut dyn Iterator<Item = String>) {
    match v {
        Value::String(s) => {
            // A short iterator can only come from a bug; mask rather than keep.
            *s = it.next().unwrap_or_else(|| MASK.to_string());
        }
        Value::Array(items) => items.iter_mut().for_each(|i| write_strings(i, it)),
        Value::Object(map) => map.values_mut().for_each(|i| write_strings(i, it)),
        _ => {}
    }
}

fn collect_request_strings(payload: &Value, out: &mut Vec<String>) {
    let message = message_of(payload);
    if !std::ptr::eq(message, payload) {
        // An MPL envelope wrapping the JSON-RPC message.
        return collect_request_strings(message, out);
    }
    if let Some(params) = payload.get("params").and_then(Value::as_object) {
        for (k, v) in params {
            if k != "name" {
                collect_strings(v, out);
            }
        }
    }
}

fn write_request_strings(payload: &mut Value, it: &mut dyn Iterator<Item = String>) {
    if !std::ptr::eq(message_of(payload), &*payload) {
        if let Some(inner) = payload.get_mut("payload") {
            write_request_strings(inner, it);
        }
        return;
    }
    if let Some(params) = payload.get_mut("params").and_then(Value::as_object_mut) {
        for (k, v) in params.iter_mut() {
            if k != "name" {
                write_strings(v, it);
            }
        }
    }
}

fn collect_response_strings(response: &Value, out: &mut Vec<String>) {
    match response.as_object() {
        Some(map) => {
            for (k, v) in map {
                if k != "jsonrpc" && k != "id" {
                    collect_strings(v, out);
                }
            }
        }
        None => collect_strings(response, out),
    }
}

fn write_response_strings(response: &mut Value, it: &mut dyn Iterator<Item = String>) {
    match response.as_object_mut() {
        Some(map) => {
            for (k, v) in map.iter_mut() {
                if k != "jsonrpc" && k != "id" {
                    write_strings(v, it);
                }
            }
        }
        None => write_strings(response, it),
    }
}

// ── hashing ─────────────────────────────────────────────────────────────────

/// SHA-256 (hex) over regulog's canonical JSON of the arguments
/// (`json.dumps(args, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`).
/// The one implementation shared with the interaction record
/// (`mpl_core::proof_record::arguments_sha256`), so the two hashes cannot diverge.
pub fn arguments_sha256(arguments: &Value) -> String {
    mpl_core::proof_record::arguments_sha256(arguments)
}

// ── responses ───────────────────────────────────────────────────────────────

fn json_response(status: StatusCode, decision: Option<&str>, body: Value) -> Response<Body> {
    let mut builder = Response::builder()
        .status(status)
        .header("content-type", "application/json");
    if let Some(d) = decision {
        builder = builder.header(HEADER_DECISION, d);
    }
    builder
        .body(Body::from(body.to_string()))
        .expect("a JSON response with literal headers always builds")
}

/// A refused `tools/call`: an MCP tool result with `isError: true`.
pub fn refusal_response(id: &Value, decision: &Decision) -> Response<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": decision.refusal_message() }],
            "structuredContent": decision.as_tool_result(),
            "isError": true,
        }
    });
    json_response(StatusCode::OK, Some(decision.decision.as_str()), body)
}

/// A request in a session that a `halt` ended. MCP answers 404 for a
/// terminated session, so the client has to start a new one (and every call
/// in it goes through the checks again).
fn session_ended_response(payload: &Value) -> Response<Body> {
    let id = payload.get("id").cloned().unwrap_or(Value::Null);
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32001,
            "message": "Regulus halted this session; start a new session.",
        }
    });
    json_response(StatusCode::NOT_FOUND, Some("halt"), body)
}

fn batch_refused_response(message: &str) -> Response<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": null,
        "error": {
            "code": -32600,
            "message": message,
        }
    });
    json_response(StatusCode::BAD_REQUEST, Some("block"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_parsing_is_strict() {
        let ok: Decision = serde_json::from_value(json!({
            "decision": "allow", "texts": ["a"], "redactions": {"email": 1}
        }))
        .unwrap();
        assert!(ok.allowed());
        for bad in [
            json!({"decision": "maybe"}),
            json!({"decision": 1}),
            json!({"decision": "allow", "texts": "a"}),
            json!({"decision": "allow", "texts": [1]}),
            json!({"decision": "allow", "redactions": {"email": true}}),
            json!({"decision": "allow", "redactions": {"email": 1.5}}),
            json!({"decision": "allow", "audit": "x"}),
            json!({"decision": "allow", "message": 3}),
            json!(["allow"]),
            json!({}),
        ] {
            assert!(
                Decision::from_json(bad.to_string().as_bytes()).is_err(),
                "{bad} should not parse"
            );
        }
        let nulls: Decision = serde_json::from_value(json!({
            "decision": "block", "texts": null, "redactions": null, "audit": null
        }))
        .unwrap();
        assert!(nulls.texts.is_empty() && nulls.redactions.is_empty());
    }

    #[test]
    fn arguments_hash_matches_python_json_dumps() {
        // python3 -c 'import json,hashlib; print(hashlib.sha256(json.dumps(
        //   {"b":[1,"x"],"a":"caf\u00e9 \"q\"","c":None,"e":"\U0001F600","f":1e-07},
        //   sort_keys=True, separators=(",",":"), ensure_ascii=False
        //   ).encode()).hexdigest())'
        assert_eq!(
            arguments_sha256(&json!({
                "b": [1, "x"], "a": "caf\u{e9} \"q\"", "c": null, "e": "\u{1F600}", "f": 1e-7
            })),
            "6697f54de291718f000155a1501df7f8f45da8b27a88cd6c121cad1cae63109c"
        );
    }

    #[test]
    fn config_rejects_unknown_keys_and_bad_values() {
        assert!(serde_yaml::from_str::<RegulusConfig>("token: abc").is_err());
        assert!(serde_yaml::from_str::<RegulusConfig>("context: {purpose: x}").is_err());
        let cfg: RegulusConfig = serde_yaml::from_str("context: {purpose_code: KYC}").unwrap();
        assert_eq!(cfg.url, DEFAULT_URL);
        assert_eq!(cfg.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert!(RegulusControl::with_token(
            &RegulusConfig {
                url: "ftp://x".into(),
                ..Default::default()
            },
            None
        )
        .is_err());
        assert!(RegulusControl::with_token(
            &RegulusConfig {
                timeout_ms: 0,
                ..Default::default()
            },
            None
        )
        .is_err());
    }

    #[test]
    fn unparseable_identity_expiry_fails_closed() {
        let mut cfg = RegulusConfig::default();
        cfg.context.identity_expires_at = Some("next tuesday".into());
        let rc = RegulusControl::with_token(&cfg, None).unwrap();
        assert_eq!(
            rc.context.identity_expires_at.as_deref(),
            Some(UNPARSEABLE_EXPIRY)
        );
    }

    #[test]
    fn refusal_message_carries_the_clause() {
        let d = Decision {
            decision: DecisionKind::Block,
            control: Some("regulus-policy".into()),
            code: Some("missing_purpose".into()),
            reason: None,
            clause: Some("GDPR Art. 5(1)(b)".into()),
            message: Some("No purpose code.".into()),
            texts: vec![],
            redactions: BTreeMap::new(),
            audit: None,
        };
        assert_eq!(d.refusal_message(), "No purpose code. (GDPR Art. 5(1)(b))");
        assert_eq!(d.as_tool_result()["regulus"]["clause"], "GDPR Art. 5(1)(b)");
    }
}
