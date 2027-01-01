//! closegate tool-call gate: ask `POST /gate/tool-call` before forwarding an MCP `tools/call`.
//!
//! [closegate](https://github.com/esploro-group/closegate) is a policy gate for
//! finance agents. Its generic tool-call gate takes
//! `{"tool_name", "tool_input", "session_id"?, "tool_use_id"?, "harness"?}` with the
//! actor in the `X-Actor-Id` header (never in the body) and answers
//! `{"decision": "allow" | "deny" | "requires_human_approval", "reason", "rule_text",
//! "rule_source", "detail", "audit_id", "request_id"?}`.
//!
//! This module mirrors closegate's own reference client, the PreToolUse hook
//! `hooks/closegate_gate_hook.py`:
//!
//! * `allow`: the call is forwarded.
//! * `deny`: the call is not forwarded; the agent gets an MCP tool result with
//!   `isError: true` quoting closegate's reason and rule text.
//! * `requires_human_approval`: the call is not forwarded; the result carries the
//!   request id and tells the agent that a human approves it, then the agent
//!   retries the identical call once.
//! * Anything else fails closed: closegate unreachable, a timeout, a non-2xx
//!   answer, a body that is not a JSON object, an unknown decision, a missing or
//!   non-`llm:` actor, a `tools/call` without a tool name, and a JSON-RPC batch
//!   that contains a gated `tools/call`.
//!
//! The actor comes only from the proxy configuration (`actor_id`) or from an
//! incoming header the deployment sets (`actor_header_from`), never from the
//! tool arguments, so the agent cannot pick who it acts as.

use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tracing::{info, warn};

use crate::qom_recorder::{QomRecorder, QomScores};

/// Default environment variable holding the gate's bearer token.
pub const DEFAULT_TOKEN_ENV: &str = "CLOSEGATE_GATE_TOKEN";
/// Profile name used for gate decisions in the QoM event log.
pub const QOM_PROFILE: &str = "closegate";

/// `closegate:` section of the proxy config. Absent means the gate is off.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClosegateConfig {
    /// Base URL of closegate's HTTP transport, e.g. `http://closegate:8001`.
    pub url: String,

    /// Name of the environment variable that holds the bearer token (optional).
    /// The token itself never goes in the config file.
    #[serde(default = "default_token_env")]
    pub token_env: String,

    /// Actor sent as `X-Actor-Id` when `actor_header_from` is unset or the
    /// header is missing. Must be an `llm:` actor, e.g. `llm:erp-agent`.
    /// When neither this nor `actor_header_from` is set, the top-level `actor`
    /// section is used (see `integrations::actor`).
    #[serde(default)]
    pub actor_id: Option<String>,

    /// Incoming request header the deployment sets with the agent's actor id,
    /// e.g. `X-MPL-Actor-Id`. Only use this when something in front of mpl
    /// sets the header and the agent cannot.
    #[serde(default)]
    pub actor_header_from: Option<String>,

    /// Value of the `harness` field closegate records.
    #[serde(default = "default_harness")]
    pub harness: String,

    /// How long to wait for closegate before failing closed.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,

    /// MCP tool names to gate, as globs (`*` and `?`). `["*"]` gates every `tools/call`.
    #[serde(default = "default_tools")]
    pub tools: Vec<String>,

    /// Prefix added to the MCP tool name before asking closegate, e.g.
    /// `mcp__erp__`, so a tool-gate map written for the Claude Code hook
    /// (which sees `mcp__<server>__<tool>`) applies unchanged. Matching against
    /// `tools` uses the name without the prefix.
    #[serde(default)]
    pub tool_name_prefix: Option<String>,
}

fn default_token_env() -> String {
    DEFAULT_TOKEN_ENV.to_string()
}

fn default_harness() -> String {
    "mpl".to_string()
}

fn default_timeout_ms() -> u64 {
    10_000
}

fn default_tools() -> Vec<String> {
    vec!["*".to_string()]
}

impl ClosegateConfig {
    /// A config with defaults for everything but the URL and actor.
    pub fn new(url: impl Into<String>, actor_id: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            token_env: default_token_env(),
            actor_id: Some(actor_id.into()),
            actor_header_from: None,
            harness: default_harness(),
            timeout_ms: default_timeout_ms(),
            tools: default_tools(),
            tool_name_prefix: None,
        }
    }

    /// Reject a config that could never let a call through or could fail open.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.url.trim().is_empty() {
            anyhow::bail!("closegate.url is empty");
        }
        if self.timeout_ms == 0 {
            anyhow::bail!("closegate.timeout_ms must be greater than 0");
        }
        if self.tools.is_empty() || self.tools.iter().any(|t| t.trim().is_empty()) {
            anyhow::bail!(
                "closegate.tools must list at least one non-empty glob (use [\"*\"] for every tool)"
            );
        }
        match (&self.actor_id, &self.actor_header_from) {
            (None, None) => anyhow::bail!(
                "closegate needs actor_id or actor_header_from: the actor is never taken from tool arguments"
            ),
            (Some(a), _) if !a.starts_with("llm:") => anyhow::bail!(
                "closegate.actor_id must be an llm: actor (got {a:?}); humans approve through closegate itself"
            ),
            (_, Some(h)) if h.trim().is_empty() => {
                anyhow::bail!("closegate.actor_header_from is empty")
            }
            _ => {}
        }
        Ok(())
    }
}

/// What mpl stores about a gate decision (interaction record, QoM event log).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosegateDecision {
    /// `allow`, `deny` or `requires_human_approval`. A call mpl blocked on its
    /// own (gate unreachable, bad answer) is `deny` with `decided_by: "mpl"`.
    pub decision: String,
    /// `closegate` when the gate answered, `mpl` when mpl failed closed itself.
    pub decided_by: String,
    /// Tool name as sent to closegate.
    pub tool_name: String,
    /// Actor sent in `X-Actor-Id`, when one was resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// closegate's reason code, or mpl's own (e.g. `GATE_UNREACHABLE`).
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl ClosegateDecision {
    /// True only for an `allow` from closegate itself.
    pub fn allowed(&self) -> bool {
        self.decision == "allow" && self.decided_by == "closegate"
    }
}

/// Reason codes for blocks mpl decides on its own.
pub mod local_reason {
    pub const GATE_UNREACHABLE: &str = "GATE_UNREACHABLE";
    pub const GATE_HTTP_ERROR: &str = "GATE_HTTP_ERROR";
    pub const GATE_BAD_ANSWER: &str = "GATE_BAD_ANSWER";
    pub const UNKNOWN_DECISION: &str = "UNKNOWN_DECISION";
    pub const NO_ACTOR: &str = "NO_ACTOR";
    pub const NO_TOOL_NAME: &str = "NO_TOOL_NAME";
    pub const BAD_ARGUMENTS: &str = "BAD_ARGUMENTS";
    pub const BATCH_NOT_GATED: &str = "BATCH_NOT_GATED";
    pub const UNREADABLE_BATCH: &str = "UNREADABLE_BATCH";
}

/// Result of gating one request.
#[derive(Debug)]
pub enum GateStep {
    /// Not a gated `tools/call`: forward as before, nothing recorded.
    NotGated,
    /// closegate allowed the call: forward it.
    Forward(ClosegateDecision),
    /// Do not forward. Return this response to the client instead.
    Block(ClosegateDecision, Response<Body>),
}

/// The configured gate: a client for closegate plus the matching rules.
#[derive(Debug)]
pub struct ClosegateGate {
    config: ClosegateConfig,
    client: reqwest::Client,
    token: Option<String>,
}

impl ClosegateGate {
    /// Build the gate from config. Fails (so the proxy does not start) on a bad config.
    pub fn from_config(config: &ClosegateConfig) -> anyhow::Result<Self> {
        config.validate()?;
        let timeout = Duration::from_millis(config.timeout_ms);
        let client = reqwest::Client::builder()
            .connect_timeout(timeout)
            .timeout(timeout)
            .build()?;
        let token = std::env::var(&config.token_env)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        info!(
            url = %config.url,
            tools = ?config.tools,
            token = token.is_some(),
            "closegate tool-call gate enabled"
        );
        Ok(Self {
            config: config.clone(),
            client,
            token,
        })
    }

    /// Config the gate was built from.
    pub fn config(&self) -> &ClosegateConfig {
        &self.config
    }

    fn gate_url(&self) -> String {
        format!("{}/gate/tool-call", self.config.url.trim_end_matches('/'))
    }

    fn is_gated(&self, mcp_tool_name: &str) -> bool {
        self.config
            .tools
            .iter()
            .any(|pattern| glob_match(pattern, mcp_tool_name))
    }

    fn gated_name(&self, mcp_tool_name: &str) -> String {
        match &self.config.tool_name_prefix {
            Some(prefix) => format!("{prefix}{mcp_tool_name}"),
            None => mcp_tool_name.to_string(),
        }
    }

    /// The actor source this gate uses (shared with the proof record).
    pub fn actor_source(&self) -> super::actor::ActorConfig {
        super::actor::ActorConfig {
            id: self.config.actor_id.clone(),
            header_from: self.config.actor_header_from.clone(),
        }
    }

    /// Resolve the actor from the configured header or value. Never from the body.
    pub fn actor(&self, headers: &HeaderMap) -> Option<String> {
        self.actor_source().resolve(headers)
    }

    /// Gate one parsed request body. `payload` is `Value::Null` for a body that is not JSON.
    pub async fn check(&self, headers: &HeaderMap, payload: &Value) -> GateStep {
        match find_tool_call(payload) {
            Found::Nothing => GateStep::NotGated,
            Found::Unreadable(what) => self.refuse_batch(
                local_reason::UNREADABLE_BATCH,
                format!(
                    "mpl closegate gate: {what} is not forwarded (fail closed). Send each \
                     tools/call as a JSON object."
                ),
            ),
            Found::Batch(names) => {
                // A batch is gated only if one of its calls would be; then it is refused whole.
                if !names.iter().any(|n| match n {
                    Some(n) => self.is_gated(n),
                    None => true,
                }) {
                    return GateStep::NotGated;
                }
                self.refuse_batch(
                    local_reason::BATCH_NOT_GATED,
                    "mpl closegate gate: a JSON-RPC batch that contains a gated tools/call is \
                     not forwarded (fail closed). Send each tools/call on its own."
                        .to_string(),
                )
            }
            Found::Call(call) => self.check_call(headers, call).await,
        }
    }

    /// Refuse a whole batch (or a body that cannot be read as one).
    fn refuse_batch(&self, reason: &str, message: String) -> GateStep {
        let decision = self.local("(batch)".to_string(), None, reason);
        warn!("{message}");
        let body = json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": -32600,
                "message": message,
                "data": {"closegate": decision},
            },
        });
        GateStep::Block(decision, json_response(&body))
    }

    async fn check_call(&self, headers: &HeaderMap, call: ToolCallRef<'_>) -> GateStep {
        let Some(mcp_name) = call.name else {
            let decision = self.local("(none)".to_string(), None, local_reason::NO_TOOL_NAME);
            return self.block(
                call.id,
                decision,
                "mpl closegate gate: the tools/call has no tool name; blocking.".to_string(),
            );
        };
        if !self.is_gated(mcp_name) {
            return GateStep::NotGated;
        }
        let tool_name = self.gated_name(mcp_name);

        let tool_input = match call.arguments {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(Value::Object(map)) => Value::Object(map.clone()),
            Some(_) => {
                let decision = self.local(tool_name.clone(), None, local_reason::BAD_ARGUMENTS);
                return self.block(
                    call.id,
                    decision,
                    format!(
                        "mpl closegate gate: the arguments of {tool_name} are not a JSON object; \
                         blocking."
                    ),
                );
            }
        };

        let actor = match self.actor(headers) {
            Some(a) if a.starts_with("llm:") => a,
            other => {
                let decision = self.local(tool_name.clone(), other.clone(), local_reason::NO_ACTOR);
                return self.block(
                    call.id,
                    decision,
                    format!(
                        "mpl closegate gate: {tool_name} is gated but no llm: actor id is \
                         configured (got {other:?}). Set closegate.actor_id, or have the \
                         deployment set the closegate.actor_header_from header, to the agent's \
                         own id, for example llm:erp-agent. Blocked."
                    ),
                );
            }
        };

        let mut body = Map::new();
        body.insert("tool_name".into(), Value::String(tool_name.clone()));
        body.insert("tool_input".into(), tool_input);
        if let Some(sid) = headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
        {
            body.insert("session_id".into(), Value::String(sid.to_string()));
        }
        match call.id {
            Some(Value::String(s)) => {
                body.insert("tool_use_id".into(), Value::String(s.clone()));
            }
            Some(Value::Number(n)) => {
                body.insert("tool_use_id".into(), Value::String(n.to_string()));
            }
            _ => {}
        }
        body.insert("harness".into(), Value::String(self.config.harness.clone()));

        let url = self.config.url.clone();
        let answer = match self.ask(&actor, &Value::Object(body)).await {
            Ok(answer) => answer,
            Err(AskError::Http(code)) => {
                let decision = self.local(
                    tool_name.clone(),
                    Some(actor),
                    local_reason::GATE_HTTP_ERROR,
                );
                return self.block(
                    call.id,
                    decision,
                    format!(
                        "mpl closegate gate: the gate at {url} refused the request (HTTP {code}); \
                         {tool_name} is blocked. Check the gate's token and logs."
                    ),
                );
            }
            Err(AskError::Other(reason, err)) => {
                let decision = self.local(tool_name.clone(), Some(actor), reason);
                return self.block(
                    call.id,
                    decision,
                    format!(
                        "mpl closegate gate: the gate at {url} is unreachable or answered badly \
                         ({err}); {tool_name} is blocked (fail closed). Start it with \
                         `closegate-engine mcp serve --transport http`, then retry."
                    ),
                );
            }
        };

        let decision_kind = answer.get("decision").and_then(Value::as_str);
        let record = ClosegateDecision {
            decision: decision_kind.unwrap_or("deny").to_string(),
            decided_by: "closegate".to_string(),
            tool_name: tool_name.clone(),
            actor: Some(actor.clone()),
            reason: str_field(&answer, "reason"),
            rule_source: answer
                .get("rule_source")
                .and_then(Value::as_str)
                .map(String::from),
            audit_id: answer.get("audit_id").and_then(Value::as_i64),
            request_id: answer
                .get("request_id")
                .and_then(Value::as_str)
                .map(String::from),
        };
        let audit = format!("audit row {}", audit_text(&answer));

        match decision_kind {
            Some("allow") => GateStep::Forward(record),
            Some("requires_human_approval") => {
                let rid = record
                    .request_id
                    .clone()
                    .unwrap_or_else(|| "None".to_string());
                let message = format!(
                    "closegate requires human approval for {tool_name} {cite} Request {rid}, \
                     {audit}. Stop and tell the user. A human other than you approves it on the \
                     gate host with: CLOSEGATE_ACTOR_ID=human:<their id> closegate-engine \
                     toolgate approve {rid} --rationale \"<why>\". After that, retry the \
                     identical call once. Do not run the approval yourself or change the \
                     arguments to get under a rule.",
                    cite = cite(&answer),
                );
                self.block_with_answer(call.id, record, message, answer)
            }
            Some("deny") => {
                let message = format!(
                    "closegate denied {tool_name} {cite} ({audit}). This is the policy's answer, \
                     not a transient error: do not retry it under a different framing; tell the \
                     user which rule blocked it.",
                    cite = cite(&answer),
                );
                self.block_with_answer(call.id, record, message, answer)
            }
            other => {
                let decision = ClosegateDecision {
                    decision: "deny".to_string(),
                    decided_by: "mpl".to_string(),
                    reason: local_reason::UNKNOWN_DECISION.to_string(),
                    ..record
                };
                let shown = other.map_or_else(|| "None".to_string(), |d| format!("{d:?}"));
                self.block(
                    call.id,
                    decision,
                    format!(
                        "mpl closegate gate: the gate answered with an unknown decision {shown}; \
                         {tool_name} is blocked."
                    ),
                )
            }
        }
    }

    async fn ask(&self, actor: &str, body: &Value) -> Result<Value, AskError> {
        let mut req = self
            .client
            .post(self.gate_url())
            .header("Content-Type", "application/json")
            .header("X-Actor-Id", actor)
            .json(body);
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AskError::Other(local_reason::GATE_UNREACHABLE, e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(AskError::Http(status.as_u16()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| AskError::Other(local_reason::GATE_UNREACHABLE, e.to_string()))?;
        let answer: Value = serde_json::from_slice(&bytes)
            .map_err(|e| AskError::Other(local_reason::GATE_BAD_ANSWER, e.to_string()))?;
        if !answer.is_object() {
            return Err(AskError::Other(
                local_reason::GATE_BAD_ANSWER,
                "the gate's answer is not a JSON object".to_string(),
            ));
        }
        Ok(answer)
    }

    fn local(&self, tool_name: String, actor: Option<String>, reason: &str) -> ClosegateDecision {
        ClosegateDecision {
            decision: "deny".to_string(),
            decided_by: "mpl".to_string(),
            tool_name,
            actor,
            reason: reason.to_string(),
            rule_source: None,
            audit_id: None,
            request_id: None,
        }
    }

    fn block(&self, id: Option<&Value>, decision: ClosegateDecision, message: String) -> GateStep {
        warn!(tool = %decision.tool_name, reason = %decision.reason, "{message}");
        let meta = serde_json::to_value(&decision).unwrap_or(Value::Null);
        GateStep::Block(decision, tool_error_response(id, &message, meta))
    }

    fn block_with_answer(
        &self,
        id: Option<&Value>,
        decision: ClosegateDecision,
        message: String,
        answer: Value,
    ) -> GateStep {
        info!(
            tool = %decision.tool_name,
            decision = %decision.decision,
            audit_id = ?decision.audit_id,
            "closegate did not allow the call"
        );
        GateStep::Block(decision, tool_error_response(id, &message, answer))
    }
}

/// Gate a request if a gate is configured, and log the decision to the QoM event log.
///
/// `Ok(outcome)` means forward (the outcome is empty when nothing was gated);
/// `Err(boxed (outcome, response))` means return that response and do not forward;
/// the outcome carries the blocking decision for the proof record.
pub async fn apply(
    gate: Option<&ClosegateGate>,
    qom: &QomRecorder,
    stype: &str,
    headers: &HeaderMap,
    payload: &Value,
    mut base: super::GateOutcome,
) -> Result<super::GateOutcome, Box<(super::GateOutcome, Response<Body>)>> {
    let Some(gate) = gate else {
        // No closegate configured: an earlier gate's decisions still ride on the record.
        return Ok(base);
    };
    let (decision, blocked) = match gate.check(headers, payload).await {
        GateStep::NotGated => return Ok(base),
        GateStep::Forward(decision) => (decision, None),
        GateStep::Block(decision, response) => (decision, Some(response)),
    };
    let mut event = qom.create_event(
        stype,
        QOM_PROFILE,
        decision.allowed(),
        QomScores::default(),
        (!decision.allowed())
            .then(|| format!("closegate {}: {}", decision.decision, decision.reason)),
        None,
    );
    base.closegate = Some(decision.clone());
    event.gate = Some(base.clone());
    qom.record_event(event).await;
    let outcome = base;
    match blocked {
        Some(response) => Err(Box::new((outcome, response))),
        None => Ok(outcome),
    }
}

enum AskError {
    Http(u16),
    Other(&'static str, String),
}

pub(crate) struct ToolCallRef<'a> {
    pub(crate) id: Option<&'a Value>,
    pub(crate) name: Option<&'a str>,
    pub(crate) arguments: Option<&'a Value>,
}

pub(crate) enum Found<'a> {
    Nothing,
    Call(ToolCallRef<'a>),
    /// Tool names of every `tools/call` in a batch (`None` when a call has no name).
    Batch(Vec<Option<&'a str>>),
    /// A batch whose shape cannot be read (see [`Rpc::Unreadable`]); refused.
    Unreadable(&'static str),
}

/// What a request body carries once any MPL envelopes around it are removed.
pub(crate) enum Rpc<'a> {
    /// One message, or a body that is not JSON-RPC at all.
    Single(&'a Value),
    /// A JSON-RPC batch: every item, each with its own envelope removed.
    Batch(Vec<&'a Value>),
    /// A batch whose calls cannot be told apart: empty, or holding an item
    /// that is not a JSON object. Every gate refuses it (fail closed).
    Unreadable(&'static str),
}

/// Whether an array is a JSON-RPC batch rather than a plain data list: it is
/// empty (an invalid batch) or at least one item is a JSON-RPC message.
fn is_batch(items: &[Value]) -> bool {
    items.is_empty()
        || items.iter().any(|item| match message_of(item) {
            Value::Array(inner) => is_batch(inner),
            m => m.get("method").is_some() || m.get("jsonrpc").is_some(),
        })
}

/// The JSON-RPC message itself, or what an MPL envelope wraps: a message, a
/// batch, or another envelope that wraps one of those.
pub(crate) fn message_of(value: &Value) -> &Value {
    if value.get("method").is_none() {
        if let Some(inner) = value.get("payload") {
            let message = message_of(inner);
            let wraps = match message {
                Value::Array(items) => is_batch(items),
                m => m.get("method").is_some(),
            };
            if wraps {
                return message;
            }
        }
    }
    value
}

/// Classify a parsed request body. A bare JSON array is always read as a batch.
pub(crate) fn rpc_of(payload: &Value) -> Rpc<'_> {
    let Value::Array(items) = message_of(payload) else {
        return Rpc::Single(message_of(payload));
    };
    if items.is_empty() {
        return Rpc::Unreadable("an empty JSON-RPC batch");
    }
    let mut messages = Vec::with_capacity(items.len());
    for item in items {
        let message = message_of(item);
        if !message.is_object() {
            return Rpc::Unreadable("a JSON-RPC batch with an item that is not a JSON object");
        }
        messages.push(message);
    }
    Rpc::Batch(messages)
}

fn as_tool_call(value: &Value) -> Option<ToolCallRef<'_>> {
    let msg = message_of(value);
    if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let params = msg.get("params");
    Some(ToolCallRef {
        id: msg.get("id"),
        name: params.and_then(|p| p.get("name")).and_then(Value::as_str),
        arguments: params.and_then(|p| p.get("arguments")),
    })
}

/// Every `tools/call` in a request: bare or enveloped, single or batched.
pub(crate) fn find_tool_call(payload: &Value) -> Found<'_> {
    match rpc_of(payload) {
        Rpc::Unreadable(what) => Found::Unreadable(what),
        Rpc::Batch(items) => {
            let names: Vec<Option<&str>> = items
                .into_iter()
                .filter_map(as_tool_call)
                .map(|c| c.name)
                .collect();
            if names.is_empty() {
                Found::Nothing
            } else {
                Found::Batch(names)
            }
        }
        Rpc::Single(message) => match as_tool_call(message) {
            Some(call) => Found::Call(call),
            None => Found::Nothing,
        },
    }
}

fn str_field(answer: &Value, key: &str) -> String {
    match answer.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "None".to_string(),
        Some(other) => other.to_string(),
    }
}

fn text_or_empty(answer: &Value, key: &str) -> String {
    match answer.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn audit_text(answer: &Value) -> String {
    match answer.get("audit_id") {
        Some(Value::Null) | None => "None".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// `(<reason>): "<rule_text>" [<rule_source>] <detail>`, as the hook writes it.
fn cite(answer: &Value) -> String {
    let mut out = format!(
        "({}): \"{}\" [{}]",
        str_field(answer, "reason"),
        text_or_empty(answer, "rule_text"),
        text_or_empty(answer, "rule_source"),
    );
    let detail = text_or_empty(answer, "detail");
    if !detail.is_empty() {
        out.push(' ');
        out.push_str(&detail);
    }
    out
}

/// A JSON-RPC response carrying an MCP tool result with `isError: true`.
fn tool_error_response(id: Option<&Value>, message: &str, closegate: Value) -> Response<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id.cloned().unwrap_or(Value::Null),
        "result": {
            "content": [{"type": "text", "text": message}],
            "isError": true,
            "_meta": {"closegate": closegate},
        },
    });
    json_response(&body)
}

fn json_response(body: &Value) -> Response<Body> {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("static JSON response with a literal header always builds")
}

/// Glob match with `*` (any run, including empty) and `?` (one character), case-sensitive.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_like_fnmatch_for_star_and_question_mark() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("*", ""));
        assert!(glob_match("post_*", "post_journal"));
        assert!(!glob_match("post_*", "read_journal"));
        assert!(glob_match("erp.?ost", "erp.post"));
        assert!(glob_match("*journal*", "post_journal_entry"));
        assert!(!glob_match("Post_*", "post_journal"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXbYY"));
    }

    #[test]
    fn validate_rejects_configs_that_could_fail_open() {
        let ok = ClosegateConfig::new("http://gate:8001", "llm:agent");
        assert!(ok.validate().is_ok());

        let mut human = ok.clone();
        human.actor_id = Some("human:alice".into());
        assert!(human.validate().is_err());

        let mut no_actor = ok.clone();
        no_actor.actor_id = None;
        assert!(no_actor.validate().is_err());
        no_actor.actor_header_from = Some("X-MPL-Actor-Id".into());
        assert!(no_actor.validate().is_ok());

        let mut no_tools = ok.clone();
        no_tools.tools = vec![];
        assert!(no_tools.validate().is_err());

        let mut no_url = ok.clone();
        no_url.url = " ".into();
        assert!(no_url.validate().is_err());

        let mut zero = ok;
        zero.timeout_ms = 0;
        assert!(zero.validate().is_err());
    }

    #[test]
    fn config_defaults_from_yaml() {
        let cfg: ClosegateConfig =
            serde_yaml::from_str("url: http://gate:8001\nactor_id: llm:agent\n").unwrap();
        assert_eq!(cfg.harness, "mpl");
        assert_eq!(cfg.tools, vec!["*".to_string()]);
        assert_eq!(cfg.token_env, DEFAULT_TOKEN_ENV);
        assert_eq!(cfg.timeout_ms, 10_000);
    }

    #[test]
    fn finds_tool_calls_directly_in_envelopes_and_in_batches() {
        let direct = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "post_journal", "arguments": {"amount": 5}}});
        match find_tool_call(&direct) {
            Found::Call(c) => {
                assert_eq!(c.name, Some("post_journal"));
                assert_eq!(c.id, Some(&json!(1)));
            }
            _ => panic!("expected a call"),
        }

        let wrapped = json!({"stype": "x", "payload": direct});
        assert!(matches!(find_tool_call(&wrapped), Found::Call(_)));

        let batch = json!([{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, direct]);
        match find_tool_call(&batch) {
            Found::Batch(names) => assert_eq!(names, vec![Some("post_journal")]),
            _ => panic!("expected a batch"),
        }

        let enveloped_batch = json!({"stype": "x", "payload": batch});
        match find_tool_call(&enveloped_batch) {
            Found::Batch(names) => assert_eq!(names, vec![Some("post_journal")]),
            _ => panic!("expected a batch inside the envelope"),
        }
        let nested = json!({"stype": "x", "payload": {"stype": "y", "payload": direct}});
        assert!(matches!(find_tool_call(&nested), Found::Call(_)));

        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        assert!(matches!(find_tool_call(&list), Found::Nothing));
        assert!(matches!(find_tool_call(&Value::Null), Found::Nothing));
    }

    #[test]
    fn unreadable_batches_are_told_apart_from_data_lists() {
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "post_journal"}});
        for batch in [json!([]), json!([call.clone(), 5]), json!([[call.clone()]])] {
            let enveloped = json!({"stype": "x", "payload": batch.clone()});
            assert!(matches!(find_tool_call(&batch), Found::Unreadable(_)));
            assert!(matches!(find_tool_call(&enveloped), Found::Unreadable(_)));
        }
        // An envelope whose payload is a plain list of data is not a batch.
        for data in [
            json!([1, 2, 3]),
            json!([{"account": "1030"}]),
            json!([[1, 2]]),
        ] {
            let enveloped = json!({"stype": "x", "payload": data});
            assert!(matches!(find_tool_call(&enveloped), Found::Nothing));
        }
    }

    #[test]
    fn cite_matches_the_hook_format() {
        let answer = json!({"reason": "MATERIALITY", "rule_text": "Over 10k needs a human",
            "rule_source": "policy.yaml#/materiality", "detail": "amount 12000"});
        assert_eq!(
            cite(&answer),
            "(MATERIALITY): \"Over 10k needs a human\" [policy.yaml#/materiality] amount 12000"
        );
        let bare = json!({"reason": "UNMAPPED_TOOL", "rule_text": "x", "rule_source": "system",
            "detail": ""});
        assert_eq!(cite(&bare), "(UNMAPPED_TOOL): \"x\" [system]");
    }

    #[test]
    fn actor_comes_from_header_then_config_never_the_body() {
        let mut cfg = ClosegateConfig::new("http://gate:8001", "llm:configured");
        cfg.actor_header_from = Some("X-MPL-Actor-Id".into());
        let gate = ClosegateGate::from_config(&cfg).unwrap();

        let mut headers = HeaderMap::new();
        assert_eq!(gate.actor(&headers).as_deref(), Some("llm:configured"));
        headers.insert("x-mpl-actor-id", "llm:from-header".parse().unwrap());
        assert_eq!(gate.actor(&headers).as_deref(), Some("llm:from-header"));
    }
}
