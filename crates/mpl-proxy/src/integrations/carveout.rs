//! carveout tool-call gate: ask carveout's `check_action` before forwarding.
//!
//! [carveout](https://github.com/esploro-group/carveout) answers "am I allowed to
//! do this?" against rule packs that cite verbatim, sha256-pinned regulation, and
//! fails closed: unknown facts and unapproved rules can never produce `compliant`.
//! Its MCP server (`carveout mcp`, stdio) exposes `check_action`.
//!
//! For a gated `tools/call`, mpl asks `check_action` and maps the verdict:
//!
//! * `compliant`: the call is forwarded.
//! * `violation`: the call is not forwarded; the agent gets an MCP tool result
//!   with `isError: true` naming the rule ids that fired and their citations.
//! * `escalate`: the call is not forwarded; the result names the rule and says a
//!   person has to decide.
//! * `not_applicable`: the pack says nothing about the call. The default is to
//!   block (fail closed, `carveout.on_not_applicable: block`); a deployment that
//!   wants the call forwarded for packs that do not cover it sets the value to
//!   `allow` explicitly.
//! * Anything else fails closed: carveout unreachable, a timeout, an answer that
//!   is not the decision record mpl expects, or a `tools/call` without a tool
//!   name. A JSON-RPC batch containing a gated `tools/call` is refused whole.
//!
//! carveout's rule packs are unreviewed drafts. A carveout verdict is a check
//! against those drafts, not legal advice and not a compliance determination.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// How much one carveout response may read from its MCP server.
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

use super::closegate::{find_tool_call, Found, ToolCallRef};
use super::GateOutcome;
use crate::qom_recorder::{QomRecorder, QomScores};

/// Profile name used for gate decisions in the QoM event log.
pub const QOM_PROFILE: &str = "carveout";

/// `carveout:` section of the proxy config. Absent means the gate is off.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CarveoutConfig {
    /// Program that runs carveout's MCP server over stdio, e.g. `carveout`.
    /// Its `mcp` subcommand serves `check_action` and friends.
    pub command: String,

    /// Arguments for `command`, e.g. `["mcp"]`.
    #[serde(default)]
    pub args: Vec<String>,

    /// How long to wait for one `check_action` answer before failing closed.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,

    /// What to do with a `not_applicable` verdict: the pack says nothing about
    /// the call. `block` (the default) fails closed; `allow` forwards; the value
    /// `escalate` holds the call for a person.
    #[serde(default = "default_on_not_applicable")]
    pub on_not_applicable: String,

    /// One entry per rule pack to consult, each with the tools it covers and the
    /// mapping from the tool call's arguments to `check_action`'s `facts`.
    #[serde(default)]
    pub checks: Vec<CarveoutCheck>,
}

/// One rule pack, the tools it gates, and how to build its `facts`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CarveoutCheck {
    /// Bare carveout pack id (`us-rule-144`), never a path: carveout rejects paths.
    pub pack: String,

    /// MCP tool names to check with this pack, as globs (`*`, `?`).
    #[serde(default = "default_tools")]
    pub tools: Vec<String>,

    /// `check_action` fact name -> where its value comes from. A value starting
    /// with `=` is a JSON literal taken verbatim (`"=true"`); anything else is
    /// the name of an argument of the tool call, and a missing argument becomes
    /// `null`, which carveout treats as unknown — and unknown never allows.
    #[serde(default)]
    pub facts: BTreeMap<String, String>,

    /// Passed to `check_action` as `require_approved`. Leave it on: draft rules
    /// can never produce `compliant` anyway, but an approved pack is the point.
    #[serde(default = "default_true")]
    pub require_approved: bool,
}

fn default_timeout_ms() -> u64 {
    10_000
}

fn default_on_not_applicable() -> String {
    "block".to_string()
}

fn default_tools() -> Vec<String> {
    vec!["*".to_string()]
}

fn default_true() -> bool {
    true
}

impl CarveoutConfig {
    /// Reject a config that could never produce an answer or could fail open.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.command.trim().is_empty() {
            anyhow::bail!("carveout.command is empty");
        }
        if self.timeout_ms == 0 {
            anyhow::bail!("carveout.timeout_ms must be greater than 0");
        }
        if !matches!(
            self.on_not_applicable.as_str(),
            "allow" | "block" | "escalate"
        ) {
            anyhow::bail!(
                "carveout.on_not_applicable must be allow, block or escalate (got {:?})",
                self.on_not_applicable
            );
        }
        if self.checks.is_empty() {
            anyhow::bail!("carveout.checks must list at least one pack (with `pack` and `tools`)");
        }
        for check in &self.checks {
            if check.pack.trim().is_empty() || check.pack.contains('/') {
                anyhow::bail!(
                    "carveout.checks.pack must be a bare pack id like \"us-rule-144\", not a path"
                );
            }
            if check.tools.is_empty() || check.tools.iter().any(|t| t.trim().is_empty()) {
                anyhow::bail!(
                    "carveout.checks.tools must list at least one non-empty glob (use [\"*\"] for every tool)"
                );
            }
            if check.facts.is_empty() {
                anyhow::bail!(
                    "carveout.checks.facts must map at least one check_action fact to an argument name"
                );
            }
        }
        Ok(())
    }
}

/// What mpl stores about a carveout decision (interaction record, QoM event log).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CarveoutDecision {
    /// `allow`, `block` or `escalate`, in the words of this issue. A call mpl
    /// blocked on its own (carveout unreachable, bad answer) is `block` with
    /// `decided_by: "mpl"`.
    pub decision: String,
    /// `carveout` when the gate answered, `mpl` when mpl failed closed itself.
    pub decided_by: String,
    /// Tool name as the call named it.
    pub tool_name: String,
    /// The pack the verdict came from, when one was consulted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// carveout's verdict for the call, when it answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// Ids of the rules that fired, from the decision record's findings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_ids: Vec<String>,
    /// carveout's reason, or mpl's own (e.g. `CARVEOUT_UNREACHABLE`).
    pub reason: String,
    /// carveout's content-addressed decision id, when it answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
}

impl CarveoutDecision {
    /// True only for an `allow` from carveout itself.
    pub fn allowed(&self) -> bool {
        self.decision == "allow" && self.decided_by == "carveout"
    }
}

/// Reason codes for blocks mpl decides on its own.
pub mod local_reason {
    pub const CARVEOUT_UNREACHABLE: &str = "CARVEOUT_UNREACHABLE";
    pub const CARVEOUT_TIMEOUT: &str = "CARVEOUT_TIMEOUT";
    pub const CARVEOUT_BAD_ANSWER: &str = "CARVEOUT_BAD_ANSWER";
    pub const UNKNOWN_VERDICT: &str = "UNKNOWN_VERDICT";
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
    /// carveout allowed the call: forward it.
    Forward(CarveoutDecision),
    /// Do not forward. Return this response to the client instead.
    Block(CarveoutDecision, Response<Body>),
}

/// The configured gate: a long-lived carveout MCP session plus the matching rules.
///
/// The session is started on the first gated call and kept alive; one JSON-RPC
/// request at a time, guarded by the mutex. Any failure kills the child so the
/// next call starts clean, and the current call fails closed.
pub struct CarveoutGate {
    config: CarveoutConfig,
    session: Mutex<Option<Session>>,
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl CarveoutGate {
    pub fn from_config(config: &CarveoutConfig) -> anyhow::Result<Self> {
        config.validate()?;
        Ok(Self {
            config: config.clone(),
            session: Mutex::new(None),
        })
    }

    pub fn config(&self) -> &CarveoutConfig {
        &self.config
    }

    /// The pack that gates this tool, if any.
    fn checks_for(&self, mcp_tool_name: &str) -> Vec<&CarveoutCheck> {
        self.config
            .checks
            .iter()
            .filter(|c| {
                c.tools
                    .iter()
                    .any(|g| super::closegate::glob_match(g, mcp_tool_name))
            })
            .collect()
    }

    /// Gate one parsed request body. `payload` is `Value::Null` for a body that is not JSON.
    pub async fn check(&self, payload: &Value) -> GateStep {
        match find_tool_call(payload) {
            Found::Nothing => GateStep::NotGated,
            Found::Unreadable(what) => {
                let decision = self.local("(batch)".to_string(), local_reason::UNREADABLE_BATCH);
                let message = format!(
                    "mpl carveout gate: {what} is not forwarded (fail closed). Send each \
                     tools/call as a JSON object."
                );
                let response = error_response(None, &message, &decision);
                GateStep::Block(decision, response)
            }
            Found::Batch(names) => {
                // A batch is gated only if one of its calls would be; then it is refused whole.
                if !names.iter().any(|n| match n {
                    Some(n) => !self.checks_for(n).is_empty(),
                    None => true,
                }) {
                    return GateStep::NotGated;
                }
                let decision = self.local("(batch)".to_string(), local_reason::BATCH_NOT_GATED);
                let message = "mpl carveout gate: a JSON-RPC batch that contains a gated \
                    tools/call is not forwarded (fail closed). Send each tools/call on its own.";
                let response = error_response(None, message, &decision);
                GateStep::Block(decision, response)
            }
            Found::Call(call) => self.check_call(call).await,
        }
    }

    async fn check_call(&self, call: ToolCallRef<'_>) -> GateStep {
        let Some(mcp_name) = call.name else {
            let decision = self.local("(none)".to_string(), local_reason::NO_TOOL_NAME);
            let response = error_response(
                call.id,
                "mpl carveout gate: the tools/call has no tool name; blocking.",
                &decision,
            );
            return GateStep::Block(decision, response);
        };
        let checks = self.checks_for(mcp_name);
        if checks.is_empty() {
            return GateStep::NotGated;
        }
        let arguments = match call.arguments {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => {
                let decision = self.local(mcp_name.to_string(), local_reason::BAD_ARGUMENTS);
                let message = format!(
                    "mpl carveout gate: the arguments of {mcp_name} are not a JSON object; \
                     blocking."
                );
                let response = error_response(call.id, &message, &decision);
                return GateStep::Block(decision, response);
            }
        };

        // Every pack that covers this tool must allow it: one `no` is a `no`.
        let mut allowed: Option<CarveoutDecision> = None;
        for check in &checks {
            let facts: Map<String, Value> = check
                .facts
                .iter()
                .map(|(fact, source)| {
                    let value = match source.strip_prefix('=') {
                        Some(literal) => serde_json::from_str(literal)
                            .unwrap_or(Value::String(literal.to_string())),
                        None => arguments.get(source).cloned().unwrap_or(Value::Null),
                    };
                    (fact.clone(), value)
                })
                .collect();

            match self
                .check_action(&check.pack, Value::Object(facts), check.require_approved)
                .await
            {
                Ok(record) => {
                    let verdict = record
                        .get("verdict")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let rule_ids = rule_ids(&record);
                    let decision_id = record
                        .get("decision_id")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let decision = match verdict.as_str() {
                        "compliant" => CarveoutDecision {
                            decision: "allow".to_string(),
                            decided_by: "carveout".to_string(),
                            tool_name: mcp_name.to_string(),
                            pack: Some(check.pack.clone()),
                            verdict: Some(verdict.clone()),
                            rule_ids: rule_ids.clone(),
                            reason: "pack scope met".to_string(),
                            decision_id,
                        },
                        "violation" => CarveoutDecision {
                            decision: "block".to_string(),
                            decided_by: "carveout".to_string(),
                            tool_name: mcp_name.to_string(),
                            pack: Some(check.pack.clone()),
                            verdict: Some(verdict.clone()),
                            rule_ids: rule_ids.clone(),
                            reason: format!("violation of {}", rule_ids.join(", ")),
                            decision_id,
                        },
                        "escalate" => CarveoutDecision {
                            decision: "escalate".to_string(),
                            decided_by: "carveout".to_string(),
                            tool_name: mcp_name.to_string(),
                            pack: Some(check.pack.clone()),
                            verdict: Some(verdict.clone()),
                            rule_ids: rule_ids.clone(),
                            reason: "escalated: a person has to decide".to_string(),
                            decision_id,
                        },
                        "not_applicable" => CarveoutDecision {
                            decision: self.config.on_not_applicable.clone(),
                            decided_by: "carveout".to_string(),
                            tool_name: mcp_name.to_string(),
                            pack: Some(check.pack.clone()),
                            verdict: Some(verdict.clone()),
                            rule_ids: rule_ids.clone(),
                            reason: format!(
                                "pack {} says nothing about this call (not_applicable)",
                                check.pack
                            ),
                            decision_id,
                        },
                        other => {
                            let d = self.local(mcp_name.to_string(), local_reason::UNKNOWN_VERDICT);
                            return GateStep::Block(
                                CarveoutDecision {
                                    verdict: Some(other.to_string()),
                                    ..d
                                },
                                error_response(
                                    call.id,
                                    &format!(
                                        "mpl carveout gate: carveout returned an unknown verdict \
                                         {other:?}; blocking."
                                    ),
                                    &CarveoutDecision {
                                        verdict: Some(other.to_string()),
                                        pack: Some(check.pack.clone()),
                                        ..self.local(
                                            mcp_name.to_string(),
                                            local_reason::UNKNOWN_VERDICT,
                                        )
                                    },
                                ),
                            );
                        }
                    };

                    if decision.allowed() {
                        allowed = Some(decision);
                        continue;
                    }
                    let rule_ids = rule_ids.clone();
                    let message = match decision.decision.as_str() {
                        "escalate" => format!(
                            "mpl carveout gate: {} escalated by pack {} — a person has to decide. \
                             Rules: {}. This is a check against unreviewed draft rules, not legal \
                             advice.",
                            mcp_name,
                            check.pack,
                            list_rules(&rule_ids)
                        ),
                        _ => format!(
                            "mpl carveout gate: {} blocked by pack {} ({}). Rules: {}. This is a \
                             check against unreviewed draft rules, not legal advice.",
                            mcp_name,
                            check.pack,
                            decision.reason,
                            list_rules(&rule_ids)
                        ),
                    };
                    let response = error_response(call.id, &message, &decision);
                    return GateStep::Block(decision, response);
                }
                Err(reason) => {
                    // Fail closed: carveout unreachable, timed out, or unreadable.
                    let decision = self.local(mcp_name.to_string(), reason);
                    let message = format!(
                        "mpl carveout gate: cannot get an answer from carveout ({}) — the \
                         call is not forwarded.",
                        decision.reason
                    );
                    let response = error_response(call.id, &message, &decision);
                    return GateStep::Block(decision, response);
                }
            }
        }

        // Report the verdict the packs actually returned: with
        // `on_not_applicable: allow`, that is `not_applicable`, not `compliant`.
        GateStep::Forward(allowed.unwrap_or_else(|| CarveoutDecision {
            decision: "allow".to_string(),
            decided_by: "carveout".to_string(),
            tool_name: mcp_name.to_string(),
            pack: checks.first().map(|c| c.pack.clone()),
            verdict: Some("compliant".to_string()),
            rule_ids: Vec::new(),
            reason: "all consulted packs allowed".to_string(),
            decision_id: None,
        }))
    }

    fn local(&self, tool_name: String, reason: &str) -> CarveoutDecision {
        CarveoutDecision {
            decision: "block".to_string(),
            decided_by: "mpl".to_string(),
            tool_name,
            pack: None,
            verdict: None,
            rule_ids: Vec::new(),
            reason: reason.to_string(),
            decision_id: None,
        }
    }

    /// One `check_action` over the MCP session: spawn on first use, then reuse.
    async fn check_action(
        &self,
        pack: &str,
        facts: Value,
        require_approved: bool,
    ) -> Result<Value, &'static str> {
        let mut guard = self.session.lock().await;
        let timeout = Duration::from_millis(self.config.timeout_ms);

        if guard.is_none() {
            match Session::spawn(&self.config).await {
                Ok(session) => *guard = Some(session),
                Err(reason) => {
                    return Err(reason);
                }
            }
        }
        let session = guard.as_mut().expect("session was just ensured");

        match session
            .call_tool(
                "check_action",
                json!({
                    "pack": pack,
                    "facts": facts,
                    "require_approved": require_approved,
                }),
                timeout,
            )
            .await
        {
            Ok(record) => Ok(record),
            Err(reason) => {
                // Kill the session so the next call starts clean; this one fails closed.
                if let Some(mut session) = guard.take() {
                    let _ = session.child.kill().await;
                }
                Err(reason)
            }
        }
    }
}

impl Session {
    async fn spawn(config: &CarveoutConfig) -> Result<Self, &'static str> {
        let mut child = tokio::process::Command::new(&config.command)
            .args(&config.args)
            // A dropped Session must not leave the child running: a carveout that
            // hangs at start-up would otherwise leak one process per gated call.
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|_| local_reason::CARVEOUT_UNREACHABLE)?;

        let stdin = child
            .stdin
            .take()
            .ok_or(local_reason::CARVEOUT_BAD_ANSWER)?;
        let stdout = child
            .stdout
            .take()
            .ok_or(local_reason::CARVEOUT_BAD_ANSWER)?;
        let mut session = Session {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };

        // MCP handshake: `initialize`, then the `initialized` notification.
        session
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "mpl-proxy", "version": "carveout-gate"},
                }),
                Duration::from_millis(config.timeout_ms),
            )
            .await?;
        session
            .notify("notifications/initialized", json!({}))
            .await
            .map_err(|_| local_reason::CARVEOUT_UNREACHABLE)?;
        Ok(session)
    }

    /// One JSON-RPC request/response over stdio, skipping the server's notifications.
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, &'static str> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .map_err(|_| local_reason::CARVEOUT_UNREACHABLE)?;
        self.stdin
            .flush()
            .await
            .map_err(|_| local_reason::CARVEOUT_UNREACHABLE)?;

        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut line = String::new();
        // Bound what one request may read, so a misbehaving server cannot grow
        // this buffer without end. Far above any decision record.
        let mut bounded = (&mut self.stdout).take(MAX_RESPONSE_BYTES);
        loop {
            tokio::select! {
                _ = &mut deadline => return Err(local_reason::CARVEOUT_TIMEOUT),
                read = bounded.read_line(&mut line) => {
                    match read {
                        // Limit hit mid-line: not a decision record, not an EOF.
                        Ok(0) if !line.is_empty() => {
                            return Err(local_reason::CARVEOUT_BAD_ANSWER)
                        }
                        Ok(0) => return Err(local_reason::CARVEOUT_UNREACHABLE), // EOF: server died
                        Ok(_) => {}
                        Err(_) => return Err(local_reason::CARVEOUT_UNREACHABLE),
                    }
                    let value: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(_) => {
                            line.clear();
                            continue; // not JSON: skip and keep waiting
                        }
                    };
                    if value.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = value.get("error") {
                            tracing::warn!("carveout MCP error for {method}: {err}");
                            return Err(local_reason::CARVEOUT_BAD_ANSWER);
                        }
                        return value
                            .get("result")
                            .cloned()
                            .ok_or(local_reason::CARVEOUT_BAD_ANSWER);
                    }
                    line.clear(); // a notification or another request's answer: keep waiting
                }
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> std::io::Result<()> {
        let line = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.stdin.write_all(format!("{line}\n").as_bytes()).await?;
        self.stdin.flush().await
    }

    async fn call_tool(
        &mut self,
        tool: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, &'static str> {
        let result = self
            .request(
                "tools/call",
                json!({"name": tool, "arguments": arguments}),
                timeout,
            )
            .await?;
        // A tool-level error cannot be a decision record; say so instead of
        // letting the text fall through to the unknown-verdict branch.
        if result
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            tracing::warn!("carveout check_action returned isError: {result}");
            return Err(local_reason::CARVEOUT_BAD_ANSWER);
        }
        // MCP wraps a tool result in content items; carveout's `check_action`
        // returns the decision record as JSON text.
        let text = result
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(|t| t.as_str())
            .ok_or(local_reason::CARVEOUT_BAD_ANSWER)?;
        serde_json::from_str(text).map_err(|_| local_reason::CARVEOUT_BAD_ANSWER)
    }
}

/// Rule ids of the findings in a carveout decision record.
fn rule_ids(record: &Value) -> Vec<String> {
    record
        .get("findings")
        .and_then(|f| f.as_array())
        .map(|findings| {
            findings
                .iter()
                .filter_map(|f| f.get("rule").and_then(|r| r.as_str()))
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn list_rules(rule_ids: &[String]) -> String {
    if rule_ids.is_empty() {
        "(none listed)".to_string()
    } else {
        rule_ids.join(", ")
    }
}

/// Gate every request: the QoM event is recorded either way, so the audit log
/// shows the carveout verdict even for a call that went through.
pub async fn apply(
    gate: Option<&CarveoutGate>,
    qom: &QomRecorder,
    stype: &str,
    headers: &HeaderMap,
    payload: &Value,
) -> Result<GateOutcome, Box<(GateOutcome, Response<Body>)>> {
    let _ = headers;
    let Some(gate) = gate else {
        return Ok(GateOutcome::default());
    };
    let (decision, blocked) = match gate.check(payload).await {
        GateStep::NotGated => return Ok(GateOutcome::default()),
        GateStep::Forward(decision) => (decision, None),
        GateStep::Block(decision, response) => (decision, Some(response)),
    };
    let mut event = qom.create_event(
        stype,
        QOM_PROFILE,
        decision.allowed(),
        QomScores::default(),
        (!decision.allowed())
            .then(|| format!("carveout {}: {}", decision.decision, decision.reason)),
        None,
    );
    event.gate = Some(GateOutcome {
        carveout: Some(decision.clone()),
        ..Default::default()
    });
    qom.record_event(event).await;
    let outcome = GateOutcome {
        carveout: Some(decision),
        ..Default::default()
    };
    match blocked {
        None => Ok(outcome),
        Some(response) => Err(Box::new((outcome, response))),
    }
}

/// A JSON-RPC response carrying an MCP tool result with `isError: true` and the
/// carveout decision under `_meta.carveout`, the way the closegate gate does.
fn error_response(
    id: Option<&Value>,
    message: &str,
    decision: &CarveoutDecision,
) -> Response<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id.cloned().unwrap_or(Value::Null),
        "result": {
            "content": [{"type": "text", "text": message}],
            "isError": true,
            "_meta": {"carveout": decision},
        },
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("static JSON response with a literal header always builds")
}
