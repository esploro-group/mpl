//! regulog proof records written by the proxy (`mpl.proof_records_dir`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use mpl_core::proof_record::{
    canonical_json_value, parse_json, sha256_hex, verify_record_file, CanonValue, RecordStatus,
};
use mpl_proxy::config::{MplConfig, ObservabilityConfig, ProxyConfig, TransportConfig};
use mpl_proxy::handlers;
use mpl_proxy::integrations::actor::ActorConfig;
use mpl_proxy::integrations::closegate::ClosegateConfig;
use mpl_proxy::proxy::ProxyState;

async fn start_upstream() -> SocketAddr {
    let app = Router::new().route(
        "/*path",
        post(|Json(req): Json<Value>| async move {
            Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": {"content": [{"type": "text", "text": "ok"}]}}))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn config(upstream: SocketAddr, dir: Option<&Path>) -> ProxyConfig {
    ProxyConfig {
        transport: TransportConfig {
            listen: "127.0.0.1:0".to_string(),
            upstream: upstream.to_string(),
            ..Default::default()
        },
        mpl: MplConfig {
            registry: "../../registry".to_string(),
            proof_records_dir: dir.map(|d| d.display().to_string()),
            ..Default::default()
        },
        observability: ObservabilityConfig {
            metrics_port: None,
            ..Default::default()
        },
        routing: vec![],
        limits: Default::default(),
        actor: ActorConfig {
            id: Some("llm:configured".into()),
            header_from: Some("X-MPL-Actor-Id".into()),
        },
        ..Default::default()
    }
}

async fn start_proxy(config: ProxyConfig) -> SocketAddr {
    let state = Arc::new(ProxyState::new(config).await.unwrap());
    let app = Router::new()
        .route("/*path", axum::routing::any(handlers::proxy_handler))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "mpl-proxy-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn records(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

fn tool_call(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": "get_quote", "arguments": {"symbol": "VOD.L", "note": "Zürich", "limit": 1e-7}}
    })
}

#[tokio::test]
async fn writes_one_verifiable_record_per_tool_call() {
    let dir = temp_dir("records");
    let upstream = start_upstream().await;
    let proxy = start_proxy(config(upstream, Some(&dir))).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("http://{proxy}/mcp"))
        .header("X-MPL-Actor-Id", "llm:desk-1")
        .json(&tool_call(1))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let upstream_body = resp.bytes().await.unwrap();

    // Not a tool call: no record.
    let resp = client
        .post(format!("http://{proxy}/mcp"))
        .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());

    let files = records(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    let path = &files[0];
    assert_eq!(
        verify_record_file(path).unwrap().status,
        RecordStatus::Valid
    );

    let record = parse_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    let id = record.get("proof_id").unwrap().as_str().unwrap();
    assert!(id.starts_with("MPL-"));
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        format!("{id}.json")
    );
    let inputs = record.get("inputs").unwrap();
    assert_eq!(
        inputs.get("kind").unwrap().as_str(),
        Some("mpl.interaction")
    );
    assert_eq!(inputs.get("tool").unwrap().as_str(), Some("get_quote"));
    assert_eq!(inputs.get("actor").unwrap().as_str(), Some("llm:desk-1"));
    assert_eq!(
        inputs.get("server").unwrap().as_str(),
        Some(upstream.to_string().as_str())
    );
    let args = tool_call(1)["params"]["arguments"].clone();
    assert_eq!(
        inputs.get("arguments_sha256").unwrap().as_str().unwrap(),
        sha256_hex(canonical_json_value(&args).unwrap().as_bytes())
    );
    let verdict = record.get("verdict").unwrap();
    assert_eq!(verdict.get("forwarded"), Some(&CanonValue::Bool(true)));
    assert_eq!(
        verdict.get("upstream_status"),
        Some(&CanonValue::Int("200".into()))
    );
    let upstream_json: Value = serde_json::from_slice(&upstream_body).unwrap();
    assert_eq!(
        verdict.get("response_sha256").unwrap().as_str().unwrap(),
        sha256_hex(canonical_json_value(&upstream_json).unwrap().as_bytes())
    );
    assert_eq!(verdict.get("closegate"), Some(&CanonValue::Null));
    assert_eq!(verdict.get("regulus"), Some(&CanonValue::Null));
    assert!(record
        .get("rule_pack_digests")
        .unwrap()
        .get("mpl.contracts")
        .and_then(CanonValue::as_str)
        .is_some_and(|d| d.len() == 64));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn off_by_default() {
    let upstream = start_upstream().await;
    let cfg = config(upstream, None);
    assert!(cfg.mpl.proof_records_dir.is_none());
    let state = ProxyState::new(cfg).await.unwrap();
    assert!(state.proof_recorder.is_none());
}

#[tokio::test]
async fn fails_closed_when_records_cannot_be_written() {
    // Startup: the directory cannot be created.
    let blocker = temp_dir("blocker");
    std::fs::write(&blocker, "not a directory").unwrap();
    let upstream = start_upstream().await;
    assert!(ProxyState::new(config(upstream, Some(&blocker)))
        .await
        .is_err());
    std::fs::remove_file(&blocker).unwrap();

    // At run time: the directory went away and a file took its place.
    let dir = temp_dir("gone");
    let proxy = start_proxy(config(upstream, Some(&dir))).await;
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, "not a directory").unwrap();
    let resp = reqwest::Client::new()
        .post(format!("http://{proxy}/mcp"))
        .json(&tool_call(3))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "E-PROOF-RECORD");
    std::fs::remove_file(&dir).unwrap();
}

#[tokio::test]
async fn records_calls_that_strict_mode_blocks() {
    let dir = temp_dir("blocked");
    let upstream = start_upstream().await;
    let mut cfg = config(upstream, Some(&dir));
    cfg.mpl.mode = mpl_proxy::config::ProxyMode::Strict;
    let proxy = start_proxy(cfg).await;

    // The body does not match the SType it claims, so strict mode blocks it.
    let resp = reqwest::Client::new()
        .post(format!("http://{proxy}/mcp"))
        .header("X-MPL-SType", "org.calendar.Event.v1")
        .json(&tool_call(4))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);

    let files = records(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        verify_record_file(&files[0]).unwrap().status,
        RecordStatus::Valid
    );
    let record = parse_json(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
    let verdict = record.get("verdict").unwrap();
    assert_eq!(verdict.get("forwarded"), Some(&CanonValue::Bool(false)));
    assert_eq!(verdict.get("upstream_status"), Some(&CanonValue::Null));
    let contract = verdict.get("contract").unwrap();
    assert_eq!(contract.get("checked"), Some(&CanonValue::Bool(true)));
    assert_eq!(contract.get("valid"), Some(&CanonValue::Bool(false)));
    assert_eq!(
        verdict.get("qom_scores_bp").unwrap().get("sf"),
        Some(&CanonValue::Int("0".into()))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Stub closegate: `read_*` allow, `post_journal` deny, `pay_*` needs approval.
/// Records the `X-Actor-Id` of each request.
async fn start_gate(actors: Arc<std::sync::Mutex<Vec<String>>>) -> SocketAddr {
    let app = Router::new().route(
        "/gate/tool-call",
        post(
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let actors = actors.clone();
                async move {
                    let actor = headers
                        .get("x-actor-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    actors.lock().unwrap().push(actor);
                    let tool = body["tool_name"].as_str().unwrap_or_default();
                    Json(if tool.starts_with("read_") {
                        json!({"decision": "allow", "reason": "READ_ONLY_TOOL", "rule_text": "",
                        "rule_source": "map#/tools/read_*", "detail": "", "audit_id": 11})
                    } else if tool.starts_with("pay_") {
                        json!({"decision": "requires_human_approval", "reason": "MATERIALITY",
                        "rule_text": "", "rule_source": "policy.yaml#/materiality",
                        "detail": "", "audit_id": 13, "request_id": "tg-abc123"})
                    } else {
                        json!({"decision": "deny", "reason": "MAP_DENIES_TOOL", "rule_text": "",
                        "rule_source": "map#/tools/post_journal", "detail": "", "audit_id": 12})
                    })
                }
            },
        ),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn named_call(id: u64, tool: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        // An actor in the arguments must never be used.
        "params": {"name": tool, "arguments": {"actor": "llm:from-arguments", "amount": 25000}}
    })
}

fn only_record(dir: &Path) -> CanonValue {
    let files = records(dir);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        verify_record_file(&files[0]).unwrap().status,
        RecordStatus::Valid
    );
    let record = parse_json(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
    std::fs::remove_file(&files[0]).unwrap();
    record
}

#[tokio::test]
async fn records_carry_the_closegate_decision_and_the_same_actor() {
    let dir = temp_dir("closegate");
    let actors = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = start_gate(actors.clone()).await;
    let upstream = start_upstream().await;
    let mut cfg = config(upstream, Some(&dir));
    // closegate sets no actor of its own: it falls back to the top-level `actor`.
    let mut cg = ClosegateConfig::new(format!("http://{gate}"), "llm:unused");
    cg.actor_id = None;
    cfg.closegate = Some(cg);
    cfg.actor = ActorConfig {
        id: Some("llm:top-level".into()),
        header_from: None,
    };
    let proxy = start_proxy(cfg).await;
    let client = reqwest::Client::new();

    let cases = [
        ("read_ledger", "allow", true, "11", None),
        ("post_journal", "deny", false, "12", None),
        (
            "pay_vendor",
            "requires_human_approval",
            false,
            "13",
            Some("tg-abc123"),
        ),
    ];
    for (n, (tool, decision, forwarded, audit_id, request_id)) in cases.into_iter().enumerate() {
        let resp = client
            .post(format!("http://{proxy}/mcp"))
            .json(&named_call(n as u64, tool))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{tool}");
        let record = only_record(&dir);
        let actor = record.get("inputs").unwrap().get("actor").unwrap().as_str();
        assert_eq!(actor, Some("llm:top-level"), "{tool}");
        assert_eq!(
            actors.lock().unwrap().last().map(String::as_str),
            actor,
            "{tool}"
        );

        let verdict = record.get("verdict").unwrap();
        assert_eq!(
            verdict.get("forwarded"),
            Some(&CanonValue::Bool(forwarded)),
            "{tool}"
        );
        let cg = verdict.get("closegate").unwrap();
        assert_eq!(
            cg.get("decision").unwrap().as_str(),
            Some(decision),
            "{tool}"
        );
        assert_eq!(cg.get("decided_by").unwrap().as_str(), Some("closegate"));
        assert_eq!(cg.get("audit_id"), Some(&CanonValue::Int(audit_id.into())));
        assert!(cg.get("rule_source").unwrap().as_str().is_some());
        assert_eq!(
            cg.get("request_id"),
            Some(&request_id.map_or(CanonValue::Null, |r| CanonValue::Str(r.into())))
        );
        assert_eq!(verdict.get("regulus"), Some(&CanonValue::Null));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
