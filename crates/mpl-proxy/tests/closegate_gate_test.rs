//! closegate tool-call gate: client -> mpl proxy -> (stub closegate) -> upstream MCP server.
//!
//! The stub answers by tool name: `read_*` allow, `post_journal` deny, `pay_*`
//! requires_human_approval, `slow` sleeps past the timeout, `boom` answers 500,
//! `garbage` answers a non-JSON 200 and `weird` an unknown decision. Every test
//! checks whether the upstream was reached.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use mpl_proxy::config::{MplConfig, ObservabilityConfig, ProxyConfig, TransportConfig};
use mpl_proxy::handlers;
use mpl_proxy::integrations::closegate::ClosegateConfig;
use mpl_proxy::proxy::ProxyState;

const TOKEN_ENV: &str = "MPL_TEST_CLOSEGATE_TOKEN_33";
const TOKEN: &str = "s3cret-gate-token";
const ACTOR: &str = "llm:erp-agent";

#[derive(Default)]
struct Upstream {
    hits: AtomicU32,
}

#[derive(Debug, Clone)]
struct GateRequest {
    actor: Option<String>,
    auth: Option<String>,
    body: Value,
}

#[derive(Default)]
struct Gate {
    requests: Mutex<Vec<GateRequest>>,
}

impl Gate {
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn last(&self) -> GateRequest {
        self.requests.lock().unwrap().last().cloned().unwrap()
    }
}

async fn start_upstream(upstream: Arc<Upstream>) -> SocketAddr {
    let handler = move |Json(req): Json<Value>| {
        let upstream = upstream.clone();
        async move {
            upstream.hits.fetch_add(1, Ordering::SeqCst);
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.get("id").cloned().unwrap_or(Value::Null),
                "result": {"content": [{"type": "text", "text": "upstream ran it"}]},
            }))
        }
    };
    let app = Router::new()
        .route("/", post(handler.clone()))
        .route("/*path", post(handler));
    serve(app).await
}

async fn start_gate(gate: Arc<Gate>) -> SocketAddr {
    let handler = move |headers: HeaderMap, Json(body): Json<Value>| {
        let gate = gate.clone();
        async move {
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from)
            };
            gate.requests.lock().unwrap().push(GateRequest {
                actor: header("x-actor-id"),
                auth: header("authorization"),
                body: body.clone(),
            });
            let tool = body["tool_name"].as_str().unwrap_or_default().to_string();
            let tool = tool.rsplit("__").next().unwrap_or_default().to_string();
            if tool.starts_with("read_") {
                return Json(json!({"decision": "allow", "reason": "READ_ONLY_TOOL",
                    "rule_text": "Reads are allowed.", "rule_source": "map#/tools/read_*",
                    "detail": "", "audit_id": 11}))
                .into_response();
            }
            match tool.as_str() {
                "post_journal" => Json(json!({"decision": "deny", "reason": "MAP_DENIES_TOOL",
                    "rule_text": "Journals are posted by the close team only.",
                    "rule_source": "map#/tools/post_journal", "detail": "", "audit_id": 12}))
                .into_response(),
                "pay_vendor" => Json(json!({"decision": "requires_human_approval",
                    "reason": "MATERIALITY",
                    "rule_text": "Payments over 10,000 need a human sign-off.",
                    "rule_source": "policy.yaml#/materiality", "detail": "amount 25000",
                    "audit_id": 13, "request_id": "tg-abc123",
                    "approve_command": "CLOSEGATE_ACTOR_ID=human:<approver> closegate-engine toolgate approve tg-abc123 --rationale \"<why>\""}))
                .into_response(),
                "slow" => {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    Json(json!({"decision": "allow"})).into_response()
                }
                "boom" => (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response(),
                "garbage" => (StatusCode::OK, "<html>not json</html>").into_response(),
                "weird" => Json(json!({"decision": "maybe", "audit_id": 14})).into_response(),
                "listy" => Json(json!(["allow"])).into_response(),
                _ => Json(json!({"decision": "deny", "reason": "UNMAPPED_TOOL",
                    "rule_text": "Unmapped tools are blocked.", "rule_source": "system",
                    "detail": "", "audit_id": 15}))
                .into_response(),
            }
        }
    };
    serve(Router::new().route("/gate/tool-call", post(handler))).await
}

async fn serve(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn gate_config(gate_addr: SocketAddr) -> ClosegateConfig {
    let mut cfg = ClosegateConfig::new(format!("http://{gate_addr}"), ACTOR);
    cfg.token_env = TOKEN_ENV.to_string();
    cfg.timeout_ms = 300;
    cfg
}

async fn start_proxy(
    upstream: SocketAddr,
    closegate: Option<ClosegateConfig>,
) -> (SocketAddr, Arc<ProxyState>) {
    std::env::set_var(TOKEN_ENV, TOKEN);
    let data_dir =
        std::env::temp_dir().join(format!("mpl-closegate-test-{}", uuid::Uuid::new_v4()));
    let config = ProxyConfig {
        transport: TransportConfig {
            listen: "127.0.0.1:0".to_string(),
            upstream: upstream.to_string(),
            ..Default::default()
        },
        mpl: MplConfig {
            registry: "../../registry".to_string(),
            ..Default::default()
        },
        observability: ObservabilityConfig {
            metrics_port: None,
            ..Default::default()
        },
        routing: vec![],
        limits: Default::default(),
        closegate,
        ..Default::default()
    };
    let state = Arc::new(
        ProxyState::with_options(config, Some(data_dir.to_str().unwrap()), false)
            .await
            .unwrap(),
    );
    let app = Router::new()
        .route("/*path", axum::routing::any(handlers::proxy_handler))
        .with_state(state.clone());
    (serve(app).await, state)
}

struct Harness {
    proxy: SocketAddr,
    state: Arc<ProxyState>,
    upstream: Arc<Upstream>,
    gate: Arc<Gate>,
}

impl Harness {
    async fn new(customise: impl FnOnce(&mut ClosegateConfig)) -> Self {
        let upstream = Arc::new(Upstream::default());
        let gate = Arc::new(Gate::default());
        let upstream_addr = start_upstream(upstream.clone()).await;
        let gate_addr = start_gate(gate.clone()).await;
        let mut cfg = gate_config(gate_addr);
        customise(&mut cfg);
        let (proxy, state) = start_proxy(upstream_addr, Some(cfg)).await;
        Self {
            proxy,
            state,
            upstream,
            gate,
        }
    }

    fn upstream_hits(&self) -> u32 {
        self.upstream.hits.load(Ordering::SeqCst)
    }

    async fn post(&self, body: Value, headers: &[(&str, &str)]) -> Value {
        let mut req = reqwest::Client::new()
            .post(format!("http://{}/mcp", self.proxy))
            .json(&body);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap()
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        self.post(tool_call(tool, arguments), &[]).await
    }
}

fn tool_call(tool: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}})
}

fn error_text(resp: &Value) -> String {
    assert_eq!(
        resp["result"]["isError"],
        json!(true),
        "expected a tool error: {resp}"
    );
    assert_eq!(resp["id"], json!(7));
    resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn allow_forwards_with_the_reference_wire_shape() {
    let h = Harness::new(|_| {}).await;
    let resp = h
        .post(
            tool_call("read_ledger", json!({"account": "1030"})),
            &[("Mcp-Session-Id", "sess-1")],
        )
        .await;

    assert_eq!(h.upstream_hits(), 1);
    assert_eq!(resp["result"]["content"][0]["text"], "upstream ran it");

    let seen = h.gate.last();
    assert_eq!(seen.actor.as_deref(), Some(ACTOR));
    assert_eq!(seen.auth.as_deref(), Some(&*format!("Bearer {TOKEN}")));
    assert_eq!(
        seen.body,
        json!({"tool_name": "read_ledger", "tool_input": {"account": "1030"},
            "session_id": "sess-1", "tool_use_id": "7", "harness": "mpl"})
    );

    let events = h.state.qom_recorder.get_events(10).await;
    let gate = events
        .iter()
        .find_map(|e| e.gate.as_ref()?.closegate.clone())
        .expect("gate decision in the QoM event log");
    assert_eq!(gate.decision, "allow");
    assert_eq!(gate.decided_by, "closegate");
    assert_eq!(gate.audit_id, Some(11));
}

#[tokio::test]
async fn deny_is_not_forwarded_and_quotes_the_rule() {
    let h = Harness::new(|_| {}).await;
    let resp = h.call("post_journal", json!({"amount": 5})).await;

    assert_eq!(h.upstream_hits(), 0);
    let text = error_text(&resp);
    assert_eq!(
        text,
        "closegate denied post_journal (MAP_DENIES_TOOL): \"Journals are posted by the close team \
         only.\" [map#/tools/post_journal] (audit row 12). This is the policy's answer, not a \
         transient error: do not retry it under a different framing; tell the user which rule \
         blocked it."
    );
    assert_eq!(resp["result"]["_meta"]["closegate"]["audit_id"], 12);

    let events = h.state.qom_recorder.get_events(10).await;
    let gate = events
        .iter()
        .find_map(|e| e.gate.as_ref()?.closegate.clone())
        .unwrap();
    assert_eq!(gate.decision, "deny");
    assert_eq!(gate.rule_source.as_deref(), Some("map#/tools/post_journal"));
}

#[tokio::test]
async fn hold_returns_request_id_and_the_retry_once_instruction() {
    let h = Harness::new(|_| {}).await;
    let resp = h.call("pay_vendor", json!({"amount": 25000})).await;

    assert_eq!(h.upstream_hits(), 0);
    let text = error_text(&resp);
    assert_eq!(
        text,
        "closegate requires human approval for pay_vendor (MATERIALITY): \"Payments over 10,000 \
         need a human sign-off.\" [policy.yaml#/materiality] amount 25000 Request tg-abc123, \
         audit row 13. Stop and tell the user. A human other than you approves it on the gate \
         host with: CLOSEGATE_ACTOR_ID=human:<their id> closegate-engine toolgate approve \
         tg-abc123 --rationale \"<why>\". After that, retry the identical call once. Do not run \
         the approval yourself or change the arguments to get under a rule."
    );
    assert_eq!(
        resp["result"]["_meta"]["closegate"]["request_id"],
        "tg-abc123"
    );

    let events = h.state.qom_recorder.get_events(10).await;
    let gate = events
        .iter()
        .find_map(|e| e.gate.as_ref()?.closegate.clone())
        .unwrap();
    assert_eq!(gate.decision, "requires_human_approval");
    assert_eq!(gate.request_id.as_deref(), Some("tg-abc123"));
}

#[tokio::test]
async fn timeout_fails_closed() {
    let h = Harness::new(|_| {}).await;
    let resp = h.call("slow", json!({})).await;
    assert_eq!(h.upstream_hits(), 0);
    let text = error_text(&resp);
    assert!(text.contains("is blocked (fail closed)"), "{text}");
    assert_eq!(resp["result"]["_meta"]["closegate"]["decided_by"], "mpl");
    assert_eq!(
        resp["result"]["_meta"]["closegate"]["reason"],
        "GATE_UNREACHABLE"
    );
}

#[tokio::test]
async fn http_500_fails_closed() {
    let h = Harness::new(|_| {}).await;
    let resp = h.call("boom", json!({})).await;
    assert_eq!(h.upstream_hits(), 0);
    let text = error_text(&resp);
    assert!(text.contains("refused the request (HTTP 500)"), "{text}");
    assert!(text.contains("boom is blocked"), "{text}");
}

#[tokio::test]
async fn unreadable_or_unknown_answers_fail_closed() {
    let h = Harness::new(|_| {}).await;
    for tool in ["garbage", "weird", "listy"] {
        let resp = h.call(tool, json!({})).await;
        let text = error_text(&resp);
        assert!(text.contains(&format!("{tool} is blocked")), "{text}");
    }
    assert_eq!(h.upstream_hits(), 0);
}

#[tokio::test]
async fn unreachable_gate_fails_closed() {
    // Bind and drop a listener to get a port nothing listens on.
    let dead = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let h = Harness::new(|cfg| cfg.url = format!("http://{dead}")).await;
    let resp = h.call("read_ledger", json!({})).await;
    assert_eq!(h.upstream_hits(), 0);
    assert!(error_text(&resp).contains("unreachable or answered badly"));
}

#[tokio::test]
async fn actor_cannot_be_overridden_by_arguments_or_client_headers() {
    let h = Harness::new(|_| {}).await;
    h.post(
        tool_call(
            "read_ledger",
            json!({"actor_id": "human:controller", "X-Actor-Id": "human:controller"}),
        ),
        &[("X-Actor-Id", "human:controller")],
    )
    .await;
    assert_eq!(h.gate.last().actor.as_deref(), Some(ACTOR));
    assert_eq!(h.upstream_hits(), 1);
}

#[tokio::test]
async fn actor_from_a_deployment_header() {
    let h = Harness::new(|cfg| {
        cfg.actor_id = None;
        cfg.actor_header_from = Some("X-MPL-Actor-Id".into());
    })
    .await;

    h.post(
        tool_call("read_ledger", json!({"actor_id": "llm:other"})),
        &[("X-MPL-Actor-Id", "llm:ap-agent")],
    )
    .await;
    assert_eq!(h.gate.last().actor.as_deref(), Some("llm:ap-agent"));
    assert_eq!(h.upstream_hits(), 1);

    // Header missing and no fallback: blocked without asking the gate.
    let resp = h
        .call("read_ledger", json!({"actor_id": "llm:other"}))
        .await;
    assert!(error_text(&resp).contains("no llm: actor id is configured"));
    assert_eq!(h.gate.count(), 1);

    // A non-llm actor is blocked locally too.
    let resp = h
        .post(
            tool_call("read_ledger", json!({})),
            &[("X-MPL-Actor-Id", "human:alice")],
        )
        .await;
    assert_eq!(resp["result"]["isError"], json!(true));
    assert_eq!(h.gate.count(), 1);
    assert_eq!(h.upstream_hits(), 1);
}

#[tokio::test]
async fn only_matching_tools_calls_are_gated() {
    let h = Harness::new(|cfg| cfg.tools = vec!["post_*".into(), "pay_*".into()]).await;

    h.call("other_tool", json!({})).await;
    h.post(
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        &[],
    )
    .await;
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 2);

    let resp = h.call("post_journal", json!({})).await;
    assert_eq!(resp["result"]["isError"], json!(true));
    assert_eq!(h.gate.count(), 1);
    assert_eq!(h.upstream_hits(), 2);
}

#[tokio::test]
async fn tool_name_prefix_is_sent_to_the_gate() {
    let h = Harness::new(|cfg| cfg.tool_name_prefix = Some("mcp__erp__".into())).await;
    h.call("read_ledger", json!({})).await;
    assert_eq!(h.gate.last().body["tool_name"], "mcp__erp__read_ledger");
    assert_eq!(h.upstream_hits(), 1);
}

#[tokio::test]
async fn batch_with_a_gated_call_is_refused() {
    let h = Harness::new(|_| {}).await;
    let resp = h
        .post(
            json!([
                {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                tool_call("read_ledger", json!({})),
            ]),
            &[],
        )
        .await;
    assert_eq!(resp["error"]["code"], -32600);
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 0);
}

fn envelope(payload: Value) -> Value {
    json!({"stype": "mcp.tools.call.v1", "payload": payload})
}

fn tools_list(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})
}

#[tokio::test]
async fn enveloped_batch_with_a_refused_call_is_refused_whole() {
    let h = Harness::new(|cfg| cfg.tools = vec!["post_*".into()]).await;
    let batch = json!([
        tool_call("read_ledger", json!({})),
        tool_call("post_journal", json!({"amount": 5})),
    ]);
    for body in [
        batch.clone(),
        envelope(batch.clone()),
        // A batch item may carry its own envelope.
        envelope(json!([envelope(tool_call("post_journal", json!({})))])),
        // Envelopes inside envelopes are read through.
        envelope(envelope(batch)),
    ] {
        let resp = h.post(body.clone(), &[]).await;
        assert_eq!(resp["error"]["code"], -32600, "{body}");
        assert_eq!(
            resp["error"]["data"]["closegate"]["reason"],
            "BATCH_NOT_GATED"
        );
    }
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 0);
}

#[tokio::test]
async fn batch_of_ungated_calls_passes_bare_or_enveloped() {
    let h = Harness::new(|cfg| cfg.tools = vec!["post_*".into()]).await;
    let batch = json!([tools_list(1), tool_call("read_ledger", json!({}))]);
    h.post(batch.clone(), &[]).await;
    h.post(envelope(batch), &[]).await;
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 2);
}

#[tokio::test]
async fn nested_envelope_tool_call_is_gated() {
    let h = Harness::new(|_| {}).await;
    let resp = h
        .post(
            envelope(envelope(tool_call("post_journal", json!({})))),
            &[],
        )
        .await;
    assert!(error_text(&resp).contains("MAP_DENIES_TOOL"), "{resp}");
    assert_eq!(h.gate.count(), 1);
    assert_eq!(h.upstream_hits(), 0);
}

#[tokio::test]
async fn unreadable_batches_are_refused_bare_or_enveloped() {
    let h = Harness::new(|cfg| cfg.tools = vec!["post_*".into()]).await;
    for batch in [
        json!([]),
        json!([tool_call("read_ledger", json!({})), 5]),
        json!([tools_list(1), [tool_call("post_journal", json!({}))]]),
    ] {
        for body in [batch.clone(), envelope(batch)] {
            let resp = h.post(body.clone(), &[]).await;
            assert_eq!(resp["error"]["code"], -32600, "{body}");
            assert_eq!(
                resp["error"]["data"]["closegate"]["reason"],
                "UNREADABLE_BATCH"
            );
        }
    }
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 0);
}

#[tokio::test]
async fn enveloped_data_lists_are_not_read_as_batches() {
    let h = Harness::new(|_| {}).await;
    h.post(envelope(json!([1, 2, 3])), &[]).await;
    h.post(envelope(json!([{"account": "1030"}])), &[]).await;
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 2);
}

#[tokio::test]
async fn bad_tool_calls_fail_closed() {
    let h = Harness::new(|_| {}).await;
    let no_name = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {}});
    error_text(&h.post(no_name, &[]).await);
    error_text(&h.call("read_ledger", json!("not an object")).await);
    assert_eq!(h.gate.count(), 0);
    assert_eq!(h.upstream_hits(), 0);
}

#[tokio::test]
async fn without_closegate_config_calls_pass_through() {
    let upstream = Arc::new(Upstream::default());
    let upstream_addr = start_upstream(upstream.clone()).await;
    let (proxy, _) = start_proxy(upstream_addr, None).await;
    let resp: Value = reqwest::Client::new()
        .post(format!("http://{proxy}/mcp"))
        .json(&tool_call("post_journal", json!({})))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp["result"]["content"][0]["text"], "upstream ran it");
    assert_eq!(upstream.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invalid_config_stops_the_proxy_from_starting() {
    let mut cfg = ClosegateConfig::new("http://127.0.0.1:1", "human:alice");
    cfg.token_env = TOKEN_ENV.to_string();
    let config = ProxyConfig {
        closegate: Some(cfg),
        ..Default::default()
    };
    assert!(ProxyState::new(config).await.is_err());
}
