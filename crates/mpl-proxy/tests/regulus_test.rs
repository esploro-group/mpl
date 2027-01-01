//! regulus control plane integration, against a stub regulus server.
//!
//! The stub answers `/v1/check` and `/v1/audit/events` with the shapes in the
//! regulus control-plane API, and can be told to block, ask for confirmation,
//! halt, time out, fail with 500 or send an unreadable answer.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use mpl_proxy::config::{MplConfig, ObservabilityConfig, ProxyConfig, ProxyMode, TransportConfig};
use mpl_proxy::integrations::closegate::ClosegateConfig;
use mpl_proxy::integrations::regulus::{
    arguments_sha256, CallContext, RegulusConfig, ADAPTER_CONTROL, UNREACHABLE,
};
use mpl_proxy::integrations::GateOutcome;
use mpl_proxy::proxy::ProxyState;

const EMAIL: &str = "alice.smith@example.com";
const IBAN: &str = "GB82 WEST 1234 5698 7654 32";
const EMAIL_TOKEN: &str = "<EMAIL_ADDRESS>";
const IBAN_TOKEN: &str = "<IBAN>";
const STYPE: &str = "test.mcp.Transfer.v1";

// ── stub regulus server ─────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum Answer {
    Allow,
    Block,
    RequireConfirmation,
    Halt,
    Status500,
    Slow,
    Garbage,
    UnknownDecision,
    /// Redaction only: allow with one text fewer than sent.
    CountMismatch,
}

#[derive(Default)]
struct StubState {
    tool: Option<Answer>,
    redaction: Option<Answer>,
    audit_500: bool,
    calls: Vec<(String, Value, Option<String>)>,
}

type Stub = Arc<Mutex<StubState>>;

fn redact(text: &str) -> (String, i64, i64) {
    let emails = text.matches(EMAIL).count() as i64;
    let ibans = text.matches(IBAN).count() as i64;
    (
        text.replace(EMAIL, EMAIL_TOKEN).replace(IBAN, IBAN_TOKEN),
        emails,
        ibans,
    )
}

fn decision_body(answer: Answer) -> Value {
    let (decision, control, code, clause, message) = match answer {
        Answer::Block => (
            "block",
            "regulus-policy",
            "missing_purpose",
            "GDPR Art. 5(1)(b)",
            "This tool needs a purpose code.",
        ),
        Answer::RequireConfirmation => (
            "require_confirmation",
            "regulus-policy",
            "needs_confirmation",
            "FCA SYSC 6.1.1R",
            "A human must confirm this transfer.",
        ),
        Answer::Halt => (
            "halt",
            "regulus-kill-switch",
            "kill_switch_active",
            "DORA Art. 11",
            "The kill switch is active.",
        ),
        _ => unreachable!(),
    };
    json!({
        "decision": decision, "control": control, "code": code,
        "reason": "stub", "clause": clause, "message": message,
        "texts": [], "redactions": {},
        "audit": {"chain_index": 1, "event_hash": "ab", "prev_event_hash": "aa"}
    })
}

async fn check(State(stub): State<Stub>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let phase = body["phase"].as_str().unwrap_or_default().to_string();
    let answer = {
        let mut s = stub.lock().unwrap();
        s.calls.push(("/v1/check".into(), body.clone(), auth));
        if phase == "tool" {
            s.tool.unwrap_or(Answer::Allow)
        } else {
            s.redaction.unwrap_or(Answer::Allow)
        }
    };
    match answer {
        Answer::Allow | Answer::CountMismatch => {
            let mut emails = 0;
            let mut ibans = 0;
            let mut texts: Vec<String> = body["texts"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| {
                            let (r, e, i) = redact(t.as_str().unwrap());
                            emails += e;
                            ibans += i;
                            r
                        })
                        .collect()
                })
                .unwrap_or_default();
            if answer == Answer::CountMismatch {
                texts.pop();
            }
            let mut redactions = BTreeMap::new();
            if emails > 0 {
                redactions.insert("email", emails);
            }
            if ibans > 0 {
                redactions.insert("iban", ibans);
            }
            Json(json!({
                "decision": "allow", "control": null, "code": null,
                "texts": texts, "redactions": redactions,
                "audit": {"chain_index": 0, "event_hash": "aa"}
            }))
            .into_response()
        }
        Answer::Status500 => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "unavailable", "message": "boom"})),
        )
            .into_response(),
        Answer::Slow => {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            Json(json!({"decision": "allow", "texts": [], "redactions": {}})).into_response()
        }
        Answer::Garbage => (StatusCode::OK, "not json").into_response(),
        Answer::UnknownDecision => Json(json!({"decision": "maybe"})).into_response(),
        other => Json(decision_body(other)).into_response(),
    }
}

async fn audit(State(stub): State<Stub>, Json(body): Json<Value>) -> Response {
    let fail = {
        let mut s = stub.lock().unwrap();
        s.calls.push(("/v1/audit/events".into(), body, None));
        s.audit_500
    };
    if fail {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "unavailable", "message": "boom"})),
        )
            .into_response();
    }
    Json(json!({"chain_index": 2, "event_hash": "cc", "prev_event_hash": "bb"})).into_response()
}

async fn start_stub(stub: Stub) -> SocketAddr {
    let app = Router::new()
        .route("/v1/check", post(check))
        .route("/v1/audit/events", post(audit))
        .with_state(stub);
    serve(app).await
}

// ── stub MCP upstream: echoes the arguments back in the result ─────────────

type Upstream = Arc<Mutex<Vec<Value>>>;

async fn mcp(State(seen): State<Upstream>, Json(req): Json<Value>) -> Json<Value> {
    seen.lock().unwrap().push(req.clone());
    let args = &req["params"]["arguments"];
    Json(json!({
        "jsonrpc": "2.0",
        "id": req["id"],
        "result": {
            "content": [{"type": "text", "text": format!("Sent to {} from {}", args["to"].as_str().unwrap_or(""), args["iban"].as_str().unwrap_or(""))}],
            "structuredContent": {"confirmation": format!("receipt for {}", args["to"].as_str().unwrap_or(""))},
            "isError": false
        }
    }))
}

async fn start_upstream(seen: Upstream) -> SocketAddr {
    let app = Router::new().route("/*path", post(mcp)).with_state(seen);
    serve(app).await
}

async fn serve(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

// ── harness ─────────────────────────────────────────────────────────────────

struct Harness {
    state: ProxyState,
    stub: Stub,
    upstream: Upstream,
    dir: PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn context() -> CallContext {
    CallContext {
        app_name: Some("payments-agent".into()),
        tenant_id: Some("acme".into()),
        purpose_code: Some("PAYMENT".into()),
        region: Some("uk".into()),
        identity_expires_at: Some("2099-01-01T00:00:00Z".into()),
        attributes: BTreeMap::from([("desk".into(), "treasury".into())]),
        ..Default::default()
    }
}

/// A registry with one SType whose `to` must be at most 3 characters, so a
/// schema error quotes the email address and lands in the QoM event log.
fn write_registry(dir: &Path) -> PathBuf {
    let reg = dir.join("registry");
    let schema_dir = reg.join("stypes/test/mcp/Transfer/v1");
    std::fs::create_dir_all(&schema_dir).unwrap();
    std::fs::write(
        schema_dir.join("schema.json"),
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {"params": {"type": "object", "properties": {
                "arguments": {"type": "object", "properties": {
                    "to": {"type": "string", "maxLength": 3}
                }}
            }}}
        })
        .to_string(),
    )
    .unwrap();
    reg
}

async fn harness_with(regulus_url: Option<String>, timeout_ms: u64) -> Harness {
    harness_full(regulus_url, timeout_ms, None).await
}

async fn harness_full(
    regulus_url: Option<String>,
    timeout_ms: u64,
    closegate: Option<ClosegateConfig>,
) -> Harness {
    let stub: Stub = Arc::default();
    let upstream: Upstream = Arc::default();
    let upstream_addr = start_upstream(upstream.clone()).await;
    let url = match regulus_url {
        Some(u) => u,
        None => format!("http://{}", start_stub(stub.clone()).await),
    };
    let dir = std::env::temp_dir().join(format!("mpl-regulus-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let registry = write_registry(&dir);
    let token_env = format!("MPL_TEST_REGULUS_TOKEN_{}", uuid::Uuid::new_v4().simple());
    std::env::set_var(&token_env, "s3cret");
    let config = ProxyConfig {
        transport: TransportConfig {
            upstream: upstream_addr.to_string(),
            ..Default::default()
        },
        mpl: MplConfig {
            registry: registry.to_string_lossy().into_owned(),
            mode: ProxyMode::Transparent,
            required_profile: Some("qom-basic".into()),
            // Proof records on in every test: `everything_stored` then checks
            // the record files hold no unredacted text either.
            proof_records_dir: Some(dir.join("proofs").to_string_lossy().into_owned()),
            ..Default::default()
        },
        observability: ObservabilityConfig {
            metrics_port: None,
            ..Default::default()
        },
        regulus: Some(RegulusConfig {
            url,
            token_env,
            context: context(),
            timeout_ms,
        }),
        closegate,
        ..Default::default()
    };
    let state = ProxyState::with_options(config, Some(dir.to_str().unwrap()), true)
        .await
        .unwrap();
    Harness {
        state,
        stub,
        upstream,
        dir,
    }
}

async fn harness() -> Harness {
    harness_with(None, 1000).await
}

fn transfer_args() -> Value {
    json!({"to": EMAIL, "iban": IBAN, "amount": 120, "memo": format!("pay {EMAIL} now")})
}

fn tool_call(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": "send_payment", "arguments": transfer_args()}})
}

async fn send(h: &Harness, body: &Value, session: Option<&str>) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, body, _) = send_full(h, body, session).await;
    (status, headers, body)
}

async fn send_full(
    h: &Harness,
    body: &Value,
    session: Option<&str>,
) -> (StatusCode, HeaderMap, Value, Option<GateOutcome>) {
    let mut req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("X-MPL-SType", STYPE);
    if let Some(s) = session {
        req = req.header("Mcp-Session-Id", s);
    }
    let req = req.body(Body::from(body.to_string())).unwrap();
    let resp = h.state.forward_request("mcp".into(), req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let gate = resp.extensions().get::<GateOutcome>().cloned();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap(),
        gate,
    )
}

fn calls(h: &Harness, path: &str) -> Vec<Value> {
    h.stub
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|(p, _, _)| p == path)
        .map(|(_, b, _)| b.clone())
        .collect()
}

/// Every byte the proxy stored on disk, plus the in-memory QoM events and
/// learning samples that the dashboard reads.
async fn everything_stored(h: &Harness) -> String {
    h.state.qom_recorder.persist_history().await;
    let mut all = String::new();
    let mut stack = vec![h.dir.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if !p.ends_with("registry") {
                    stack.push(p);
                }
            } else {
                all.push_str(&std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let events = h.state.qom_recorder.get_events(1000).await;
    all.push_str(&serde_json::to_string(&events).unwrap());
    let samples = h.state.traffic_recorder.get_samples(STYPE);
    all.push_str(&serde_json::to_string(&samples).unwrap());
    all
}

fn assert_no_pii(stored: &str) {
    assert!(!stored.contains(EMAIL), "email address stored unredacted");
    assert!(!stored.contains("alice.smith"), "email local part stored");
    assert!(!stored.contains(IBAN), "IBAN stored unredacted");
    assert!(!stored.contains("GB82"), "IBAN prefix stored");
}

fn assert_refused(body: &Value, id: u64, decision: &str) -> String {
    assert_eq!(body["id"], id);
    assert_eq!(body["result"]["isError"], true);
    assert_eq!(
        body["result"]["structuredContent"]["regulus"]["decision"],
        decision
    );
    body["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

// ── tests ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn allow_stores_only_redacted_text_and_audits_the_call() {
    let h = harness().await;
    let (status, _, body) = send(&h, &tool_call(7), Some("sess-1")).await;
    assert_eq!(status, StatusCode::OK);

    // The tool got the real arguments and the agent the real result.
    let upstream = h.upstream.lock().unwrap().clone();
    assert_eq!(upstream.len(), 1);
    assert_eq!(upstream[0]["params"]["arguments"], transfer_args());
    assert_eq!(body["result"]["isError"], false);
    assert!(body["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains(EMAIL));

    // 1. tool check: kill switch and policy, with the exact CallContext.
    let checks = calls(&h, "/v1/check");
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0]["phase"], "tool");
    assert_eq!(checks[0]["target"], "send_payment");
    assert_eq!(checks[0]["args"], transfer_args());
    assert!(checks[0].get("texts").is_none());
    assert_eq!(
        checks[0]["context"],
        json!({
            "app_name": "payments-agent", "tenant_id": "acme", "session_id": "sess-1",
            "purpose_code": "PAYMENT", "region": "uk",
            "identity_expires_at": "2099-01-01T00:00:00Z",
            "attributes": {"desk": "treasury"}
        })
    );
    let auth = h.stub.lock().unwrap().calls[0].2.clone();
    assert_eq!(auth.as_deref(), Some("Bearer s3cret"));

    // 2. redaction of arguments, result and validation errors.
    assert_eq!(checks[1]["phase"], "model_output");
    assert!(checks[1].get("target").is_none());
    let texts: Vec<&str> = checks[1]["texts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert!(texts.contains(&EMAIL) && texts.contains(&IBAN));
    assert!(texts.iter().any(|t| t.starts_with("Sent to ")));
    assert!(
        !texts.contains(&"send_payment"),
        "the tool name is not redacted"
    );

    // 3. audit event: argument names only, and the hash of the originals.
    let audits = calls(&h, "/v1/audit/events");
    assert_eq!(audits.len(), 1);
    let ev = &audits[0];
    assert_eq!(ev["type"], "tool_execution");
    assert_eq!(ev["operation"], "tool.call");
    assert_eq!(ev["resource"], "send_payment");
    assert_eq!(ev["outcome"], "success");
    assert_eq!(
        ev["details"]["argument_names"],
        json!(["amount", "iban", "memo", "to"])
    );
    assert_eq!(
        ev["details"]["arguments_sha256"],
        arguments_sha256(&transfer_args())
    );
    assert_no_pii(&ev.to_string());

    // Stored copies: redacted, with the placeholders regulus returned.
    let stored = everything_stored(&h).await;
    assert_no_pii(&stored);
    let samples = h.state.traffic_recorder.get_samples(STYPE);
    assert_eq!(samples.len(), 1);
    let args = &samples[0].payload["params"]["arguments"];
    assert_eq!(args["to"], EMAIL_TOKEN);
    assert_eq!(args["iban"], IBAN_TOKEN);
    assert_eq!(args["amount"], 120);
    assert_eq!(samples[0].payload["params"]["name"], "send_payment");
    let resp = samples[0].response.as_ref().unwrap();
    assert_eq!(
        resp["result"]["content"][0]["text"],
        format!("Sent to {EMAIL_TOKEN} from {IBAN_TOKEN}")
    );
    // The schema error quoted the email; the event log holds the redacted one.
    let events = h.state.qom_recorder.get_events(10).await;
    assert_eq!(events.len(), 1);
    let reason = events[0].failure_reason.as_deref().unwrap();
    assert!(reason.contains(EMAIL_TOKEN), "{reason}");
}

#[tokio::test]
async fn block_is_an_is_error_result_with_message_and_clause() {
    let h = harness().await;
    h.stub.lock().unwrap().tool = Some(Answer::Block);
    let (status, headers, body) = send(&h, &tool_call(1), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-mpl-regulus-decision"], "block");
    let text = assert_refused(&body, 1, "block");
    assert_eq!(text, "This tool needs a purpose code. (GDPR Art. 5(1)(b))");
    assert_eq!(
        body["result"]["structuredContent"]["regulus"]["clause"],
        "GDPR Art. 5(1)(b)"
    );
    assert!(h.upstream.lock().unwrap().is_empty());
    assert_eq!(calls(&h, "/v1/check").len(), 1);
    assert!(calls(&h, "/v1/audit/events").is_empty());
    assert_no_pii(&everything_stored(&h).await);
}

#[tokio::test]
async fn require_confirmation_is_refused() {
    let h = harness().await;
    h.stub.lock().unwrap().tool = Some(Answer::RequireConfirmation);
    let (_, _, body) = send(&h, &tool_call(2), None).await;
    let text = assert_refused(&body, 2, "require_confirmation");
    assert!(text.contains("A human must confirm") && text.contains("FCA SYSC 6.1.1R"));
    assert!(h.upstream.lock().unwrap().is_empty());
    assert_no_pii(&everything_stored(&h).await);
}

#[tokio::test]
async fn halt_refuses_and_ends_the_session() {
    let h = harness().await;
    h.stub.lock().unwrap().tool = Some(Answer::Halt);
    let (_, _, body) = send(&h, &tool_call(3), Some("sess-h")).await;
    assert!(assert_refused(&body, 3, "halt").contains("kill switch"));

    // The session is over: refused without asking regulus or the upstream.
    h.stub.lock().unwrap().tool = Some(Answer::Allow);
    let list = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"});
    for req in [tool_call(4), list] {
        let (status, _, body) = send(&h, &req, Some("sess-h")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("halted"));
    }
    assert_eq!(calls(&h, "/v1/check").len(), 1);
    assert!(h.upstream.lock().unwrap().is_empty());

    // A new session is checked again.
    let (_, _, body) = send(&h, &tool_call(5), Some("sess-new")).await;
    assert_eq!(body["result"]["isError"], false);
    assert_no_pii(&everything_stored(&h).await);
}

async fn assert_fails_closed(h: &Harness, id: u64) {
    let (status, headers, body) = send(h, &tool_call(id), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-mpl-regulus-decision"], "block");
    assert_refused(&body, id, "block");
    let detail = &body["result"]["structuredContent"]["regulus"];
    assert_eq!(detail["control"], ADAPTER_CONTROL);
    assert_eq!(detail["code"], UNREACHABLE);
    assert!(h.upstream.lock().unwrap().is_empty(), "tool ran");
    assert_no_pii(&everything_stored(h).await);
}

#[tokio::test]
async fn tool_check_timeout_fails_closed() {
    let h = harness_with(None, 200).await;
    h.stub.lock().unwrap().tool = Some(Answer::Slow);
    assert_fails_closed(&h, 10).await;
}

#[tokio::test]
async fn tool_check_500_fails_closed() {
    let h = harness().await;
    h.stub.lock().unwrap().tool = Some(Answer::Status500);
    assert_fails_closed(&h, 11).await;
}

#[tokio::test]
async fn unreadable_answers_fail_closed() {
    for answer in [Answer::Garbage, Answer::UnknownDecision] {
        let h = harness().await;
        h.stub.lock().unwrap().tool = Some(answer);
        assert_fails_closed(&h, 12).await;
    }
}

#[tokio::test]
async fn unreachable_server_fails_closed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let h = harness_with(Some(format!("http://{addr}")), 1000).await;
    assert_fails_closed(&h, 13).await;
}

/// After the tool ran: anything but a clean redaction and a recorded audit
/// event withholds the result, and nothing unredacted is stored.
async fn assert_post_call_fails_closed(h: &Harness, id: u64) {
    let (_, _, body) = send(h, &tool_call(id), None).await;
    let text = assert_refused(&body, id, "block");
    assert!(!text.contains(EMAIL));
    assert_eq!(h.upstream.lock().unwrap().len(), 1);
    let stored = everything_stored(h).await;
    assert_no_pii(&stored);
}

#[tokio::test]
async fn redaction_500_masks_storage_and_fails_closed() {
    let h = harness().await;
    h.stub.lock().unwrap().redaction = Some(Answer::Status500);
    assert_post_call_fails_closed(&h, 20).await;
    let samples = h.state.traffic_recorder.get_samples(STYPE);
    assert_eq!(
        samples[0].payload["params"]["arguments"]["to"],
        "[REDACTED]"
    );
    assert!(calls(&h, "/v1/audit/events").is_empty());
}

#[tokio::test]
async fn redaction_errors_fail_closed() {
    for answer in [
        Answer::CountMismatch,
        Answer::Slow,
        Answer::Garbage,
        Answer::Block,
    ] {
        let h = harness_with(None, 500).await;
        h.stub.lock().unwrap().redaction = Some(answer);
        assert_post_call_fails_closed(&h, 21).await;
    }
}

#[tokio::test]
async fn audit_failure_fails_closed() {
    let h = harness().await;
    h.stub.lock().unwrap().audit_500 = true;
    assert_post_call_fails_closed(&h, 30).await;
    let samples = h.state.traffic_recorder.get_samples(STYPE);
    assert_eq!(samples[0].payload["params"]["arguments"]["to"], EMAIL_TOKEN);
}

#[tokio::test]
async fn other_requests_pass_without_regulus() {
    let h = harness().await;
    let (status, _, _) = send(
        &h,
        &json!({"jsonrpc": "2.0", "id": 40, "method": "tools/list"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(h.stub.lock().unwrap().calls.is_empty());
    assert_eq!(h.upstream.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn batched_tool_calls_are_refused() {
    let h = harness().await;
    let (status, _, _) = send(&h, &json!([tool_call(50)]), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(h.upstream.lock().unwrap().is_empty());
    assert_no_pii(&everything_stored(&h).await);
}

fn tools_list(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})
}

#[tokio::test]
async fn enveloped_batch_with_a_tool_call_is_refused() {
    let h = harness().await;
    for body in [
        json!({"stype": STYPE, "payload": [tools_list(51), tool_call(52)]}),
        // A batch item may carry its own envelope.
        json!({"stype": STYPE, "payload": [{"stype": STYPE, "payload": tool_call(53)}]}),
        // Envelopes inside envelopes are read through.
        json!({"stype": STYPE, "payload": {"stype": STYPE, "payload": [tool_call(54)]}}),
    ] {
        let (status, _, resp) = send(&h, &body, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(resp["error"]["code"], -32600);
    }
    assert!(h.upstream.lock().unwrap().is_empty());
    assert!(calls(&h, "/v1/check").is_empty());
    assert_no_pii(&everything_stored(&h).await);
}

#[tokio::test]
async fn batches_without_a_tool_call_pass_bare_or_enveloped() {
    let h = harness().await;
    for body in [
        json!([tools_list(55), tools_list(56)]),
        json!({"stype": STYPE, "payload": [tools_list(57), tools_list(58)]}),
    ] {
        let (status, _, _) = send(&h, &body, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(h.upstream.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn unreadable_batches_are_refused_bare_or_enveloped() {
    let h = harness().await;
    for batch in [
        json!([]),
        json!([tool_call(59), 5]),
        json!([tools_list(60), "x"]),
    ] {
        for body in [batch.clone(), json!({"stype": STYPE, "payload": batch})] {
            let (status, _, resp) = send(&h, &body, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(resp["error"]["code"], -32600);
        }
    }
    assert!(h.upstream.lock().unwrap().is_empty());
    assert!(calls(&h, "/v1/check").is_empty());
}

#[test]
fn off_unless_configured_and_bad_config_is_an_error() {
    assert!(ProxyConfig::default().regulus.is_none());
    let dir = std::env::temp_dir().join(format!("mpl-regulus-cfg-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let good = dir.join("good.yaml");
    std::fs::write(
        &good,
        "transport: {listen: '0.0.0.0:9443', upstream: 'x:1'}\nmpl: {}\nobservability: {}\n\
         regulus:\n  url: http://127.0.0.1:8787\n  timeout_ms: 2000\n  context:\n    purpose_code: KYC\n    tenant_id: acme\n",
    )
    .unwrap();
    let cfg = ProxyConfig::load_with_env(&good).unwrap();
    let rc = cfg.regulus.unwrap();
    assert_eq!(rc.timeout_ms, 2000);
    assert_eq!(rc.token_env, "REGULUS_SERVER_TOKEN");
    assert_eq!(rc.context.purpose_code.as_deref(), Some("KYC"));

    // A typo in the regulus section must not silently turn it off.
    let bad = dir.join("bad.yaml");
    std::fs::write(
        &bad,
        "transport: {listen: '0.0.0.0:9443', upstream: 'x:1'}\nmpl: {}\nobservability: {}\n\
         regulus:\n  url: http://127.0.0.1:8787\n  token: abc\n",
    )
    .unwrap();
    assert!(ProxyConfig::load_with_env(&bad).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_outcome_carries_the_regulus_decisions() {
    let h = harness().await;
    let (_, _, _, gate) = send_full(&h, &tool_call(60), None).await;
    let rg = gate.unwrap().regulus.unwrap();
    assert_eq!(rg.decision, "allow");
    assert_eq!(
        rg.arguments_sha256.as_deref(),
        Some(arguments_sha256(&transfer_args()).as_str())
    );
    assert!(rg.redactions.get("email").is_some_and(|n| *n > 0));
    assert!(rg.redactions.get("iban").is_some_and(|n| *n > 0));
    assert_eq!(rg.execution_audit.as_ref().unwrap()["chain_index"], 2);
    assert_no_pii(&serde_json::to_string(&rg).unwrap());

    h.stub.lock().unwrap().tool = Some(Answer::Block);
    let (_, _, _, gate) = send_full(&h, &tool_call(61), None).await;
    let rg = gate.unwrap().regulus.unwrap();
    assert_eq!(rg.decision, "block");
    assert_eq!(rg.clause.as_deref(), Some("GDPR Art. 5(1)(b)"));
}

#[tokio::test]
async fn envelope_wrapped_tool_calls_are_checked_and_redacted() {
    let h = harness().await;
    let body = json!({"id": "env-1", "stype": STYPE, "payload": tool_call(70)});
    let (_, _, _) = send(&h, &body, None).await;
    let checks = calls(&h, "/v1/check");
    assert_eq!(checks[0]["phase"], "tool");
    assert_eq!(checks[0]["target"], "send_payment");
    assert_eq!(h.upstream.lock().unwrap().len(), 1);
    assert_no_pii(&everything_stored(&h).await);
}

/// An unreachable closegate fails closed, which shows the order: a regulus
/// refusal answers first; a regulus allow then reaches closegate.
fn unreachable_closegate() -> ClosegateConfig {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut cfg = ClosegateConfig::new(format!("http://{addr}"), "llm:payments-agent");
    cfg.timeout_ms = 500;
    cfg
}

#[tokio::test]
async fn regulus_checks_before_closegate_and_shares_its_actor() {
    let h = harness_full(None, 1000, Some(unreachable_closegate())).await;
    h.stub.lock().unwrap().tool = Some(Answer::Block);
    let (_, _, body) = send(&h, &tool_call(80), None).await;
    assert_refused(&body, 80, "block");
    assert!(body["result"]["structuredContent"]["regulus"].is_object());

    h.stub.lock().unwrap().tool = Some(Answer::Allow);
    let (_, _, body, gate) = send_full(&h, &tool_call(81), None).await;
    assert_eq!(body["result"]["isError"], true);
    assert!(body["result"]["structuredContent"].get("regulus").is_none());
    assert!(gate.is_none() || gate.unwrap().regulus.is_none());
    assert!(h.upstream.lock().unwrap().is_empty());
    assert!(calls(&h, "/v1/audit/events").is_empty());

    // closegate's actor (config actor_id) is the regulus agent_name.
    let checks = calls(&h, "/v1/check");
    assert!(checks
        .iter()
        .all(|c| c["context"]["agent_name"] == "llm:payments-agent"));
    assert_no_pii(&everything_stored(&h).await);
}

// ── regulog proof records (#32) ─────────────────────────────────────────────

fn proof_records(h: &Harness) -> Vec<mpl_core::proof_record::CanonValue> {
    use mpl_core::proof_record::{parse_json, verify_record_file, RecordStatus};
    let dir = h.dir.join("proofs");
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        assert_eq!(verify_record_file(&p).unwrap().status, RecordStatus::Valid);
        out.push(parse_json(&std::fs::read_to_string(&p).unwrap()).unwrap());
    }
    out
}

fn str_at<'a>(v: &'a mpl_core::proof_record::CanonValue, path: &[&str]) -> Option<&'a str> {
    path.iter().try_fold(v, |v, k| v.get(k))?.as_str()
}

#[tokio::test]
async fn proof_record_holds_redacted_arguments_and_links_the_audit_chain() {
    let h = harness().await;
    let (status, _, _) = send(&h, &tool_call(90), Some("sess-90")).await;
    assert_eq!(status, StatusCode::OK);

    let records = proof_records(&h);
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    // Redacted copies only; the raw arguments appear only as their hash.
    assert_eq!(
        str_at(rec, &["inputs", "redacted_arguments", "to"]),
        Some(EMAIL_TOKEN)
    );
    assert_eq!(
        str_at(rec, &["inputs", "redacted_arguments", "iban"]),
        Some(IBAN_TOKEN)
    );
    let args_sha = str_at(rec, &["inputs", "arguments_sha256"]).unwrap();
    assert_eq!(args_sha, arguments_sha256(&transfer_args()));

    // One arguments_sha256 for both, and the audit event points at the record.
    let audits = calls(&h, "/v1/audit/events");
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0]["details"]["arguments_sha256"], args_sha);
    assert_eq!(
        audits[0]["details"]["record_sha256"].as_str(),
        str_at(rec, &["record_sha256"])
    );

    // verdict.regulus is the regulus decision, with the redaction counts.
    assert_eq!(
        str_at(rec, &["verdict", "regulus", "decision"]),
        Some("allow")
    );
    assert_eq!(
        str_at(rec, &["verdict", "regulus", "arguments_sha256"]),
        Some(args_sha)
    );
    assert!(rec
        .get("verdict")
        .and_then(|v| v.get("regulus"))
        .and_then(|r| r.get("redactions"))
        .is_some());
    // The schema error quoted the email; the record holds the redacted one.
    let errors = rec
        .get("verdict")
        .and_then(|v| v.get("contract"))
        .and_then(|c| c.get("errors"))
        .unwrap();
    assert!(mpl_core::proof_record::canonical_json(errors).contains(EMAIL_TOKEN));
    assert_no_pii(&everything_stored(&h).await);
}

#[tokio::test]
async fn refused_calls_get_a_record_with_the_regulus_decision() {
    let h = harness().await;
    h.stub.lock().unwrap().tool = Some(Answer::Block);
    let (_, _, body) = send(&h, &tool_call(91), None).await;
    assert_refused(&body, 91, "block");

    let records = proof_records(&h);
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    use mpl_core::proof_record::CanonValue;
    let verdict = rec.get("verdict").unwrap();
    assert_eq!(verdict.get("forwarded"), Some(&CanonValue::Bool(false)));
    assert_eq!(str_at(verdict, &["regulus", "decision"]), Some("block"));
    // Nothing was redacted before the refusal, so nothing but the hash is kept.
    assert_eq!(
        rec.get("inputs").unwrap().get("redacted_arguments"),
        Some(&CanonValue::Null)
    );
    assert_no_pii(&everything_stored(&h).await);
}

#[tokio::test]
async fn record_regulus_and_closegate_name_the_same_actor() {
    let h = harness_full(None, 1000, Some(unreachable_closegate())).await;
    let (_, _, body) = send(&h, &tool_call(92), None).await;
    assert_eq!(body["result"]["isError"], true);

    let records = proof_records(&h);
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(
        str_at(rec, &["inputs", "actor"]),
        Some("llm:payments-agent")
    );
    let checks = calls(&h, "/v1/check");
    assert_eq!(checks[0]["context"]["agent_name"], "llm:payments-agent");
    // closegate blocked it (unreachable: mpl decided), after regulus allowed it.
    assert_eq!(
        str_at(rec, &["verdict", "closegate", "decided_by"]),
        Some("mpl")
    );
    assert_eq!(
        str_at(rec, &["verdict", "closegate", "decision"]),
        Some("deny")
    );
    assert_eq!(
        str_at(rec, &["verdict", "regulus", "decision"]),
        Some("allow")
    );
    assert_no_pii(&everything_stored(&h).await);
}
