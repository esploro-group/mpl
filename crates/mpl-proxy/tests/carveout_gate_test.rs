//! The carveout tool-call gate, against a stub MCP server.
//!
//! The stub (`fixtures/carveout_stub.py`) is a real stdio MCP server, so these
//! tests cover the wire protocol and the fail-closed mapping, not a mocked type.

use mpl_proxy::integrations::carveout::{CarveoutCheck, CarveoutConfig, CarveoutGate, GateStep};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn stub_path() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/carveout_stub.py");
    path.to_string_lossy().into_owned()
}

fn config(verdict: &str) -> CarveoutConfig {
    CarveoutConfig {
        command: "python3".to_string(),
        // The verdict rides on the command line: the tests run concurrently in
        // one process, so an environment variable would race between them.
        args: vec![stub_path(), verdict.to_string()],
        timeout_ms: 10_000,
        on_not_applicable: "block".to_string(),
        checks: vec![CarveoutCheck {
            pack: "us-rule-144".to_string(),
            tools: vec!["send_promotion".to_string()],
            facts: BTreeMap::from([
                ("retail.customer".to_string(), "customer_kind".to_string()),
                ("promotion.seen_by".to_string(), "=10".to_string()),
            ]),
            require_approved: true,
        }],
    }
    .with_verdict(verdict)
}

// The stub reads its verdict from the environment, so each test gets its own gate.
trait WithVerdict {
    fn with_verdict(self, verdict: &str) -> Self;
}

impl WithVerdict for CarveoutConfig {
    fn with_verdict(self, verdict: &str) -> Self {
        // The env var is read by the stub process, which the gate spawns per test.
        std::env::set_var("CARVEOUT_STUB_VERDICT", verdict);
        self
    }
}

fn tool_call(arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": "send_promotion", "arguments": arguments}})
}

async fn block_text(step: GateStep) -> String {
    match step {
        GateStep::Block(_, response) => {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("static response body")
                .to_vec();
            let value: Value = serde_json::from_slice(&body).expect("JSON body");
            value["result"]["content"][0]["text"]
                .as_str()
                .expect("text content")
                .to_string()
        }
        other => panic!("expected a GateStep::Block, got {other:?}"),
    }
}

async fn block_meta(step: GateStep) -> Value {
    match step {
        GateStep::Block(_, response) => {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("static response body")
                .to_vec();
            let value: Value = serde_json::from_slice(&body).expect("JSON body");
            value["result"]["_meta"]["carveout"].clone()
        }
        other => panic!("expected a GateStep::Block, got {other:?}"),
    }
}

#[tokio::test]
async fn a_compliant_verdict_forwards_the_call() {
    let gate = CarveoutGate::from_config(&config("compliant")).unwrap();
    match gate
        .check(&tool_call(json!({"customer_kind": "professional"})))
        .await
    {
        GateStep::Forward(decision) => {
            assert_eq!(decision.decision, "allow");
            assert_eq!(decision.decided_by, "carveout");
            assert_eq!(decision.verdict.as_deref(), Some("compliant"));
            assert_eq!(decision.pack.as_deref(), Some("us-rule-144"));
        }
        other => panic!("expected the call to be forwarded, got {other:?}"),
    }
}

#[tokio::test]
async fn a_violation_blocks_and_names_the_rules() {
    let gate = CarveoutGate::from_config(&config("violation")).unwrap();
    let text = block_text(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert!(text.contains("blocked by pack us-rule-144"), "{text}");
    // The rule id carries the fact value the mapping produced, so the message
    // proves the argument reached carveout.
    assert!(text.contains("stub-rule.retail.customer.retail"), "{text}");
    assert!(text.contains("not legal advice"), "{text}");
    let meta = block_meta(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert_eq!(meta["decision"], json!("block"));
    assert_eq!(meta["verdict"], json!("violation"));
}

#[tokio::test]
async fn an_escalation_holds_the_call_for_a_person() {
    let gate = CarveoutGate::from_config(&config("escalate")).unwrap();
    let text = block_text(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert!(text.contains("a person has to decide"), "{text}");
}

#[tokio::test]
async fn not_applicable_fails_closed_by_default() {
    let gate = CarveoutGate::from_config(&config("not_applicable")).unwrap();
    let meta = block_meta(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert_eq!(meta["decision"], json!("block"));
    assert_eq!(meta["verdict"], json!("not_applicable"));
}

#[tokio::test]
async fn not_applicable_can_be_configured_to_allow() {
    let mut cfg = config("not_applicable");
    cfg.on_not_applicable = "allow".to_string();
    let gate = CarveoutGate::from_config(&cfg).unwrap();
    match gate
        .check(&tool_call(json!({"customer_kind": "retail"})))
        .await
    {
        GateStep::Forward(decision) => {
            assert_eq!(decision.verdict.as_deref(), Some("not_applicable"))
        }
        other => panic!("expected the configured allow, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unreachable_server_blocks_and_mpl_takes_the_blame() {
    let mut cfg = config("compliant");
    cfg.command = "definitely-not-a-real-binary-462".to_string();
    cfg.args = vec![];
    let gate = CarveoutGate::from_config(&cfg).unwrap();
    let meta = block_meta(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert_eq!(meta["decision"], json!("block"));
    assert_eq!(meta["decided_by"], json!("mpl"));
    assert_eq!(meta["reason"], json!("CARVEOUT_UNREACHABLE"));
}

#[tokio::test]
async fn an_is_error_tool_result_blocks_with_a_bad_answer_reason() {
    let gate = CarveoutGate::from_config(&config("error")).unwrap();
    let meta = block_meta(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert_eq!(meta["decision"], json!("block"));
    assert_eq!(meta["decided_by"], json!("mpl"));
    assert_eq!(meta["reason"], json!("CARVEOUT_BAD_ANSWER"));
}

#[tokio::test]
async fn a_server_that_hangs_at_handshake_is_killed_not_orphaned() {
    let mut cfg = config("hang");
    cfg.timeout_ms = 300;
    let gate = CarveoutGate::from_config(&cfg).unwrap();
    // The handshake times out, so the gate refuses the call...
    let meta = block_meta(
        gate.check(&tool_call(json!({"customer_kind": "retail"})))
            .await,
    )
    .await;
    assert_eq!(meta["reason"], json!("CARVEOUT_TIMEOUT"));
    // ...and the child it started is gone, not left running. `kill_on_drop` is
    // what makes the second half true; the verdict in argv keeps this pgrep from
    // matching the stub processes other tests start.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let out = std::process::Command::new("pgrep")
        .args(["-f", "carveout_stub.py hang"])
        .output()
        .expect("pgrep");
    assert!(
        out.stdout.is_empty(),
        "orphaned stub still running: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[tokio::test]
async fn a_tool_no_pack_covers_is_not_gated() {
    let gate = CarveoutGate::from_config(&config("violation")).unwrap();
    let other = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": "read_file", "arguments": {}}});
    assert!(matches!(gate.check(&other).await, GateStep::NotGated));
}

#[tokio::test]
async fn a_malformed_config_is_rejected_before_any_call() {
    let mut cfg = config("compliant");
    cfg.command = "   ".to_string();
    assert!(CarveoutGate::from_config(&cfg).is_err());

    let mut cfg = config("compliant");
    cfg.on_not_applicable = "forward".to_string();
    assert!(CarveoutGate::from_config(&cfg).is_err());

    let mut cfg = config("compliant");
    cfg.checks[0].pack = "/etc/passwd".to_string();
    assert!(CarveoutGate::from_config(&cfg).is_err());
}

// ── through the proxy: batches, bare or inside an MPL envelope ──────────────

mod through_the_proxy {
    use super::*;
    use axum::{routing::post, Json, Router};
    use mpl_proxy::config::{MplConfig, ObservabilityConfig, ProxyConfig, TransportConfig};
    use mpl_proxy::handlers;
    use mpl_proxy::proxy::ProxyState;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    async fn serve(app: Router) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    struct Proxy {
        addr: SocketAddr,
        hits: Arc<AtomicU32>,
    }

    impl Proxy {
        async fn start(verdict: &str) -> Self {
            let hits = Arc::new(AtomicU32::new(0));
            let counter = hits.clone();
            let handler = move |Json(req): Json<Value>| {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"jsonrpc": "2.0", "id": req.get("id").cloned(),
                        "result": {"content": [{"type": "text", "text": "upstream ran it"}]}}))
                }
            };
            let upstream = serve(Router::new().route("/*path", post(handler))).await;
            let data_dir =
                std::env::temp_dir().join(format!("mpl-carveout-test-{}", uuid::Uuid::new_v4()));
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
                carveout: Some(config(verdict)),
                ..Default::default()
            };
            let state = Arc::new(
                ProxyState::with_options(config, Some(data_dir.to_str().unwrap()), false)
                    .await
                    .unwrap(),
            );
            let app = Router::new()
                .route("/*path", axum::routing::any(handlers::proxy_handler))
                .with_state(state);
            Self {
                addr: serve(app).await,
                hits,
            }
        }

        async fn post(&self, body: &Value) -> Value {
            let resp = reqwest::Client::new()
                .post(format!("http://{}/mcp", self.addr))
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 200);
            resp.json().await.unwrap()
        }

        fn hits(&self) -> u32 {
            self.hits.load(Ordering::SeqCst)
        }
    }

    fn envelope(payload: Value) -> Value {
        json!({"stype": "mcp.tools.call.v1", "payload": payload})
    }

    fn other_call() -> Value {
        json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": {"name": "read_ledger", "arguments": {}}})
    }

    fn block_reason(resp: &Value) -> &Value {
        assert_eq!(resp["result"]["isError"], json!(true), "{resp}");
        &resp["result"]["_meta"]["carveout"]["reason"]
    }

    #[tokio::test]
    async fn enveloped_batch_with_a_gated_call_is_refused_whole() {
        let proxy = Proxy::start("compliant").await;
        let batch = json!([other_call(), tool_call(json!({"customer_kind": "retail"}))]);
        for body in [
            batch.clone(),
            envelope(batch.clone()),
            envelope(json!([envelope(tool_call(json!({})))])),
            envelope(envelope(batch)),
        ] {
            let resp = proxy.post(&body).await;
            assert_eq!(block_reason(&resp), "BATCH_NOT_GATED", "{body}");
        }
        assert_eq!(proxy.hits(), 0);
    }

    #[tokio::test]
    async fn batch_of_ungated_calls_passes_bare_or_enveloped() {
        let proxy = Proxy::start("compliant").await;
        let batch = json!([other_call(), {"jsonrpc": "2.0", "id": 9, "method": "tools/list"}]);
        proxy.post(&batch).await;
        proxy.post(&envelope(batch)).await;
        assert_eq!(proxy.hits(), 2);
    }

    #[tokio::test]
    async fn nested_envelope_tool_call_is_gated() {
        let proxy = Proxy::start("violation").await;
        let body = envelope(envelope(tool_call(json!({"customer_kind": "retail"}))));
        let resp = proxy.post(&body).await;
        assert_eq!(resp["result"]["isError"], json!(true), "{resp}");
        assert_eq!(resp["result"]["_meta"]["carveout"]["verdict"], "violation");
        assert_eq!(proxy.hits(), 0);
    }

    #[tokio::test]
    async fn unreadable_batches_are_refused_bare_or_enveloped() {
        let proxy = Proxy::start("compliant").await;
        for batch in [json!([]), json!([other_call(), 5]), json!([[other_call()]])] {
            for body in [batch.clone(), envelope(batch)] {
                let resp = proxy.post(&body).await;
                assert_eq!(block_reason(&resp), "UNREADABLE_BATCH", "{body}");
            }
        }
        assert_eq!(proxy.hits(), 0);
    }
}
