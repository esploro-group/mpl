//! Integration tests for HTTPS listener, HTTPS upstream, mTLS, fail-closed
//! validation, and certificate reloading.

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{routing::any, routing::get, routing::post, Json, Router};
use mpl_proxy::config::{
    ListenTlsConfig, ProxyConfig, TlsConfig, TransportConfig, UpstreamTlsConfig,
};
use mpl_proxy::handlers;
use mpl_proxy::middleware::MplMiddleware;
use mpl_proxy::proxy::ProxyState;
use mpl_proxy::tls::{serve_tls, TlsListenerState};
use rcgen::{BasicConstraints, Certificate, CertificateParams, IsCa, KeyPair};
use reqwest::{Certificate as ReqwestCert, Client, Identity};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tower::ServiceBuilder;

const REGISTRY_PATH: &str = "../../registry";

struct CertBundle {
    ca_pem: String,
    ca_cert: Certificate,
    ca_key: KeyPair,
}

impl CertBundle {
    fn new_ca(cn: &str) -> Self {
        let mut params = CertificateParams::new(vec![cn.to_string()]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca_cert = params.self_signed(&ca_key).unwrap();
        let ca_pem = ca_cert.pem();
        Self {
            ca_pem,
            ca_cert,
            ca_key,
        }
    }

    fn issue_leaf(&self, sans: &[&str]) -> (String, String) {
        let params =
            CertificateParams::new(sans.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        let key = KeyPair::generate().unwrap();
        let cert = params.signed_by(&key, &self.ca_cert, &self.ca_key).unwrap();
        (cert.pem(), key.serialize_pem())
    }
}

fn write_pem(dir: &TempDir, name: &str, contents: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, contents).unwrap();
    path
}

fn build_proxy_router(state: Arc<ProxyState>) -> Router {
    Router::new()
        .route("/health", get(handlers::health))
        .route("/capabilities", get(handlers::capabilities))
        .route("/.well-known/ai-alpn", post(handlers::ai_alpn_handshake))
        .route("/*path", any(handlers::proxy_handler))
        .with_state(state.clone())
        .layer(ServiceBuilder::new().layer(MplMiddleware::new(state)))
}

async fn start_tls_upstream(
    cert_path: PathBuf,
    key_path: PathBuf,
    client_ca: Option<PathBuf>,
) -> SocketAddr {
    let app = Router::new().route(
        "/mcp",
        post(|Json(body): Json<Value>| async move {
            Json(json!({
                "jsonrpc": "2.0",
                "id": body.get("id").cloned().unwrap_or(json!(1)),
                "result": { "ok": true }
            }))
        }),
    );

    let tls_state = Arc::new(
        TlsListenerState::new(ListenTlsConfig {
            cert_file: cert_path.to_string_lossy().into_owned(),
            key_file: key_path.to_string_lossy().into_owned(),
            client_ca: client_ca.map(|p| p.to_string_lossy().into_owned()),
        })
        .unwrap(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = serve_tls(listener, tls_state, app).await;
    });
    addr
}

async fn start_tls_proxy(config: ProxyConfig) -> (SocketAddr, Arc<TlsListenerState>) {
    let listen_tls = config
        .transport
        .tls
        .as_ref()
        .unwrap()
        .listen
        .clone()
        .unwrap();
    let tls_state = Arc::new(TlsListenerState::new(listen_tls).unwrap());
    let proxy_state = Arc::new(ProxyState::new(config).await.unwrap());
    let app = build_proxy_router(proxy_state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tls_state_clone = tls_state.clone();
    tokio::spawn(async move {
        let _ = serve_tls(listener, tls_state_clone, app).await;
    });
    (addr, tls_state)
}

#[test]
fn upstream_base_url_preserves_scheme_and_defaults_to_http() {
    let bare = TransportConfig {
        upstream: "mcp.internal:8080".to_string(),
        ..Default::default()
    };
    assert_eq!(bare.upstream_base_url(), "http://mcp.internal:8080");

    let https = TransportConfig {
        upstream: "https://mcp.internal:8443/".to_string(),
        ..Default::default()
    };
    assert_eq!(https.upstream_base_url(), "https://mcp.internal:8443");

    let http = TransportConfig {
        upstream: "http://mcp.internal:8080".to_string(),
        ..Default::default()
    };
    assert_eq!(http.upstream_base_url(), "http://mcp.internal:8080");
}

#[tokio::test]
async fn fail_closed_on_missing_or_invalid_tls_files() {
    let dir = TempDir::new().unwrap();
    let ca = CertBundle::new_ca("test-ca");
    let (cert_pem, key_pem) = ca.issue_leaf(&["localhost", "127.0.0.1"]);
    let cert_path = write_pem(&dir, "server.crt", &cert_pem);
    let key_path = write_pem(&dir, "server.key", &key_pem);
    let bad_pem = write_pem(&dir, "bad.pem", "not a pem");

    // Missing listener cert_file
    assert!(TlsListenerState::new(ListenTlsConfig {
        cert_file: dir
            .path()
            .join("missing.crt")
            .to_string_lossy()
            .into_owned(),
        key_file: key_path.to_string_lossy().into_owned(),
        client_ca: None,
    })
    .is_err());

    // Invalid listener key_file
    assert!(TlsListenerState::new(ListenTlsConfig {
        cert_file: cert_path.to_string_lossy().into_owned(),
        key_file: bad_pem.to_string_lossy().into_owned(),
        client_ca: None,
    })
    .is_err());

    // Invalid listener client_ca
    assert!(TlsListenerState::new(ListenTlsConfig {
        cert_file: cert_path.to_string_lossy().into_owned(),
        key_file: key_path.to_string_lossy().into_owned(),
        client_ca: Some(bad_pem.to_string_lossy().into_owned()),
    })
    .is_err());

    // Missing upstream ca_file
    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.tls = Some(TlsConfig {
        upstream: Some(UpstreamTlsConfig {
            ca_file: Some(
                dir.path()
                    .join("missing-ca.crt")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..Default::default()
        }),
        listen: None,
    });
    assert!(ProxyState::new(cfg).await.is_err());

    // Mismatched upstream client_cert without client_key
    let mut cfg2 = ProxyConfig::default();
    cfg2.mpl.registry = REGISTRY_PATH.to_string();
    cfg2.transport.tls = Some(TlsConfig {
        upstream: Some(UpstreamTlsConfig {
            client_cert: Some(cert_path.to_string_lossy().into_owned()),
            client_key: None,
            ..Default::default()
        }),
        listen: None,
    });
    assert!(ProxyState::new(cfg2).await.is_err());
}

#[tokio::test]
async fn https_listener_and_https_upstream_with_custom_ca() {
    let dir = TempDir::new().unwrap();
    let ca = CertBundle::new_ca("bank-ca");
    let ca_path = write_pem(&dir, "ca.crt", &ca.ca_pem);

    let (up_cert, up_key) = ca.issue_leaf(&["127.0.0.1", "localhost"]);
    let up_cert_path = write_pem(&dir, "up.crt", &up_cert);
    let up_key_path = write_pem(&dir, "up.key", &up_key);
    let upstream_addr = start_tls_upstream(up_cert_path, up_key_path, None).await;

    let (px_cert, px_key) = ca.issue_leaf(&["127.0.0.1", "localhost"]);
    let px_cert_path = write_pem(&dir, "px.crt", &px_cert);
    let px_key_path = write_pem(&dir, "px.key", &px_key);

    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.upstream = format!("https://{}", upstream_addr);
    cfg.transport.tls = Some(TlsConfig {
        upstream: Some(UpstreamTlsConfig {
            ca_file: Some(ca_path.to_string_lossy().into_owned()),
            ..Default::default()
        }),
        listen: Some(ListenTlsConfig {
            cert_file: px_cert_path.to_string_lossy().into_owned(),
            key_file: px_key_path.to_string_lossy().into_owned(),
            client_ca: None,
        }),
    });

    let (proxy_addr, _) = start_tls_proxy(cfg).await;

    // Client trusting the custom CA succeeds
    let client = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(ca.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();

    let resp = client
        .post(format!("https://{}/mcp", proxy_addr))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["result"]["ok"], json!(true));

    // Client without the custom CA fails TLS verification
    let untrusting_client = Client::builder().use_rustls_tls().build().unwrap();
    assert!(untrusting_client
        .get(format!("https://{}/health", proxy_addr))
        .send()
        .await
        .is_err());
}

#[tokio::test]
async fn mtls_listener_rejects_missing_or_wrong_client_cert() {
    let dir = TempDir::new().unwrap();
    let trusted_ca = CertBundle::new_ca("trusted-ca");
    let untrusted_ca = CertBundle::new_ca("untrusted-ca");

    let trusted_ca_path = write_pem(&dir, "trusted-ca.crt", &trusted_ca.ca_pem);
    let (px_cert, px_key) = trusted_ca.issue_leaf(&["127.0.0.1", "localhost"]);
    let px_cert_path = write_pem(&dir, "px.crt", &px_cert);
    let px_key_path = write_pem(&dir, "px.key", &px_key);

    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.tls = Some(TlsConfig {
        upstream: None,
        listen: Some(ListenTlsConfig {
            cert_file: px_cert_path.to_string_lossy().into_owned(),
            key_file: px_key_path.to_string_lossy().into_owned(),
            client_ca: Some(trusted_ca_path.to_string_lossy().into_owned()),
        }),
    });

    let (proxy_addr, _) = start_tls_proxy(cfg).await;
    let url = format!("https://{}/health", proxy_addr);

    // 1. No client cert -> rejected
    let no_cert_client = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(trusted_ca.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    assert!(no_cert_client.get(&url).send().await.is_err());

    // 2. Client cert signed by untrusted CA -> rejected
    let (bad_cli_cert, bad_cli_key) = untrusted_ca.issue_leaf(&["bad-client"]);
    let bad_identity =
        Identity::from_pem(format!("{bad_cli_cert}\n{bad_cli_key}").as_bytes()).unwrap();
    let bad_cert_client = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(trusted_ca.ca_pem.as_bytes()).unwrap())
        .identity(bad_identity)
        .build()
        .unwrap();
    assert!(bad_cert_client.get(&url).send().await.is_err());

    // 3. Client cert signed by trusted CA -> accepted
    let (good_cli_cert, good_cli_key) = trusted_ca.issue_leaf(&["good-client"]);
    let good_identity =
        Identity::from_pem(format!("{good_cli_cert}\n{good_cli_key}").as_bytes()).unwrap();
    let good_cert_client = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(trusted_ca.ca_pem.as_bytes()).unwrap())
        .identity(good_identity)
        .build()
        .unwrap();
    let resp = good_cert_client.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn mtls_upstream_and_insecure_skip_verify_flag() {
    let dir = TempDir::new().unwrap();
    let ca = CertBundle::new_ca("mtls-ca");
    let ca_path = write_pem(&dir, "ca.crt", &ca.ca_pem);

    let (up_cert, up_key) = ca.issue_leaf(&["127.0.0.1", "localhost"]);
    let up_cert_path = write_pem(&dir, "up.crt", &up_cert);
    let up_key_path = write_pem(&dir, "up.key", &up_key);
    let upstream_addr = start_tls_upstream(up_cert_path, up_key_path, Some(ca_path.clone())).await;

    let (cli_cert, cli_key) = ca.issue_leaf(&["mpl-proxy-client"]);
    let cli_cert_path = write_pem(&dir, "cli.crt", &cli_cert);
    let cli_key_path = write_pem(&dir, "cli.key", &cli_key);

    let (px_cert, px_key) = ca.issue_leaf(&["127.0.0.1", "localhost"]);
    let px_cert_path = write_pem(&dir, "px.crt", &px_cert);
    let px_key_path = write_pem(&dir, "px.key", &px_key);

    // Default insecure_skip_verify is false
    assert!(!UpstreamTlsConfig::default().insecure_skip_verify);

    // Proxy with mTLS client cert + CA succeeds against mTLS upstream
    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.upstream = format!("https://{}", upstream_addr);
    cfg.transport.tls = Some(TlsConfig {
        upstream: Some(UpstreamTlsConfig {
            ca_file: Some(ca_path.to_string_lossy().into_owned()),
            client_cert: Some(cli_cert_path.to_string_lossy().into_owned()),
            client_key: Some(cli_key_path.to_string_lossy().into_owned()),
            insecure_skip_verify: false,
        }),
        listen: Some(ListenTlsConfig {
            cert_file: px_cert_path.to_string_lossy().into_owned(),
            key_file: px_key_path.to_string_lossy().into_owned(),
            client_ca: None,
        }),
    });

    let (proxy_addr, _) = start_tls_proxy(cfg).await;
    let client = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(ca.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();

    let resp = client
        .post(format!("https://{}/mcp", proxy_addr))
        .json(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn tls_listener_reloads_certificates_and_keeps_valid_on_error() {
    let dir = TempDir::new().unwrap();
    let ca1 = CertBundle::new_ca("ca-1");
    let ca2 = CertBundle::new_ca("ca-2");

    let (cert1, key1) = ca1.issue_leaf(&["127.0.0.1", "localhost"]);
    let cert_path = write_pem(&dir, "server.crt", &cert1);
    let key_path = write_pem(&dir, "server.key", &key1);

    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.tls = Some(TlsConfig {
        upstream: None,
        listen: Some(ListenTlsConfig {
            cert_file: cert_path.to_string_lossy().into_owned(),
            key_file: key_path.to_string_lossy().into_owned(),
            client_ca: None,
        }),
    });

    let (proxy_addr, tls_state) = start_tls_proxy(cfg).await;
    let url = format!("https://{}/health", proxy_addr);

    let client_ca1 = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(ca1.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    let client_ca2 = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(ca2.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();

    assert_eq!(client_ca1.get(&url).send().await.unwrap().status(), 200);
    assert!(client_ca2.get(&url).send().await.is_err());

    // Corrupt cert file -> reload fails, previous valid config remains active
    fs::write(&cert_path, "corrupted").unwrap();
    assert!(tls_state.reload().is_err());
    assert_eq!(client_ca1.get(&url).send().await.unwrap().status(), 200);

    // Replace with cert signed by ca2 -> reload succeeds, new clients see cert2
    let (cert2, key2) = ca2.issue_leaf(&["127.0.0.1", "localhost"]);
    fs::write(&cert_path, cert2).unwrap();
    fs::write(&key_path, key2).unwrap();
    tls_state.reload().unwrap();

    assert_eq!(client_ca2.get(&url).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn tls_reload_watcher_picks_up_mtime_change() {
    let dir = TempDir::new().unwrap();
    let ca1 = CertBundle::new_ca("ca-1");
    let ca2 = CertBundle::new_ca("ca-2");

    let (cert1, key1) = ca1.issue_leaf(&["127.0.0.1", "localhost"]);
    let cert_path = write_pem(&dir, "server.crt", &cert1);
    let key_path = write_pem(&dir, "server.key", &key1);

    let mut cfg = ProxyConfig::default();
    cfg.mpl.registry = REGISTRY_PATH.to_string();
    cfg.transport.tls = Some(TlsConfig {
        upstream: None,
        listen: Some(ListenTlsConfig {
            cert_file: cert_path.to_string_lossy().into_owned(),
            key_file: key_path.to_string_lossy().into_owned(),
            client_ca: None,
        }),
    });

    let (proxy_addr, _tls_state) = start_tls_proxy(cfg).await;
    let url = format!("https://{}/health", proxy_addr);

    let client_ca2 = Client::builder()
        .use_rustls_tls()
        .add_root_certificate(ReqwestCert::from_pem(ca2.ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();

    assert!(client_ca2.get(&url).send().await.is_err());

    // Sleep briefly so filesystem mtime advances past the initial snapshot, then write ca2 cert+key
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (cert2, key2) = ca2.issue_leaf(&["127.0.0.1", "localhost"]);
    fs::write(&cert_path, cert2).unwrap();
    fs::write(&key_path, key2).unwrap();

    // Watcher polls every 2s; wait up to 6s for it to reload
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        if let Ok(resp) = client_ca2.get(&url).send().await {
            if resp.status() == 200 {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "TLS reload watcher did not pick up updated cert within 6s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}
