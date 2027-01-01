//! TLS configuration, fail-closed certificate loading, and hot reload.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperServerBuilder;
use hyper_util::service::TowerToHyperService;
use reqwest::{Certificate, Client, Identity};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, error, info, warn};

use crate::config::{ListenTlsConfig, TransportConfig};

const RELOAD_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Ensure rustls has a process-wide CryptoProvider installed.
#[allow(deprecated)]
pub fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Load one or more PEM-encoded X.509 certificates from `path`.
pub fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let file = File::open(path)
        .with_context(|| format!("failed to open certificate file '{}'", path.display()))?;
    let mut reader = BufReader::new(file);
    let raw_certs = rustls_pemfile::certs(&mut reader)
        .with_context(|| format!("failed to parse PEM certificates in '{}'", path.display()))?;
    if raw_certs.is_empty() {
        bail!("no certificates found in '{}'", path.display());
    }
    Ok(raw_certs.into_iter().map(CertificateDer::from).collect())
}

/// Load a PEM-encoded private key (PKCS#1, PKCS#8, or SEC1 EC) from `path`.
pub fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
    let file = File::open(path)
        .with_context(|| format!("failed to open private key file '{}'", path.display()))?;
    let mut reader = BufReader::new(file);
    let items = rustls_pemfile::read_all(&mut reader)
        .with_context(|| format!("failed to parse PEM private key in '{}'", path.display()))?;

    for item in items {
        match item {
            rustls_pemfile::Item::RSAKey(k) => return Ok(PrivateKeyDer::Pkcs1(k.into())),
            rustls_pemfile::Item::PKCS8Key(k) => return Ok(PrivateKeyDer::Pkcs8(k.into())),
            rustls_pemfile::Item::ECKey(k) => return Ok(PrivateKeyDer::Sec1(k.into())),
            _ => {}
        }
    }

    bail!("no private key found in '{}'", path.display());
}

/// Build the upstream `reqwest::Client` from `TransportConfig`, failing closed
/// if any configured TLS file cannot be loaded or parsed.
pub fn build_upstream_client(transport: &TransportConfig) -> Result<Client> {
    ensure_crypto_provider();

    let mut builder = Client::builder()
        .use_rustls_tls()
        .connect_timeout(transport.connect_timeout())
        .timeout(transport.request_timeout())
        .pool_idle_timeout(transport.idle_timeout());

    if let Some(tls) = transport.tls.as_ref().and_then(|t| t.upstream.as_ref()) {
        if tls.insecure_skip_verify {
            warn!(
                "TLS certificate verification is DISABLED for upstream connections \
                 (transport.tls.upstream.insecure_skip_verify = true); do not use in production"
            );
            builder = builder.danger_accept_invalid_certs(true);
        }

        if let Some(ca_path) = &tls.ca_file {
            let ca_certs = load_certs(Path::new(ca_path))?;
            for cert in ca_certs {
                let reqwest_cert = Certificate::from_der(cert.as_ref())
                    .with_context(|| format!("invalid CA certificate DER in '{}'", ca_path))?;
                builder = builder.add_root_certificate(reqwest_cert);
            }
        }

        match (&tls.client_cert, &tls.client_key) {
            (Some(cert_path), Some(key_path)) => {
                // Validate both files eagerly so errors report the exact failing path.
                let _ = load_certs(Path::new(cert_path))?;
                let _ = load_private_key(Path::new(key_path))?;

                let mut combined = std::fs::read(cert_path).with_context(|| {
                    format!("failed to read client certificate '{}'", cert_path)
                })?;
                if !combined.ends_with(b"\n") {
                    combined.push(b'\n');
                }
                let key_bytes = std::fs::read(key_path)
                    .with_context(|| format!("failed to read client private key '{}'", key_path))?;
                combined.extend_from_slice(&key_bytes);

                let identity = Identity::from_pem(&combined).with_context(|| {
                    format!(
                        "failed to build mTLS identity from '{}' and '{}'",
                        cert_path, key_path
                    )
                })?;
                builder = builder.identity(identity);
            }
            (Some(_), None) | (None, Some(_)) => {
                bail!(
                    "both transport.tls.upstream.client_cert and \
                     transport.tls.upstream.client_key must be set together"
                );
            }
            (None, None) => {}
        }
    }

    builder
        .build()
        .context("failed to build upstream HTTP client")
}

/// Build a `rustls::ServerConfig` from `ListenTlsConfig`, failing closed on
/// missing or invalid certificates, keys, or client CA bundles.
pub fn build_server_config(cfg: &ListenTlsConfig) -> Result<Arc<ServerConfig>> {
    ensure_crypto_provider();

    let certs = load_certs(Path::new(&cfg.cert_file))?;
    let key = load_private_key(Path::new(&cfg.key_file))?;

    let provider = ring_provider();
    let server_config = if let Some(client_ca_path) = &cfg.client_ca {
        let ca_certs = load_certs(Path::new(client_ca_path))?;
        let mut root_store = RootCertStore::empty();
        for cert in ca_certs {
            root_store.add(cert).with_context(|| {
                format!(
                    "failed to add client CA certificate from '{}'",
                    client_ca_path
                )
            })?;
        }
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(root_store), provider.clone())
                .build()
                .with_context(|| {
                    format!(
                        "failed to build client certificate verifier from '{}'",
                        client_ca_path
                    )
                })?;
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .context("failed to configure mTLS server certificates")?
    } else {
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .context("failed to configure TLS server certificates")?
    };

    Ok(Arc::new(server_config))
}

/// Holds the active `rustls::ServerConfig` and supports atomic reload on
/// certificate file changes or `SIGHUP`.
pub struct TlsListenerState {
    config: ListenTlsConfig,
    current: RwLock<Arc<ServerConfig>>,
}

impl TlsListenerState {
    /// Load and validate initial TLS configuration (fails closed on error).
    pub fn new(config: ListenTlsConfig) -> Result<Self> {
        let initial = build_server_config(&config)?;
        Ok(Self {
            config,
            current: RwLock::new(initial),
        })
    }

    /// Return the currently active `ServerConfig`.
    pub fn current_config(&self) -> Arc<ServerConfig> {
        self.current
            .read()
            .expect("TLS config lock poisoned")
            .clone()
    }

    /// Reload certificates from disk. On error, keeps the previous valid config.
    pub fn reload(&self) -> Result<()> {
        let next = build_server_config(&self.config)?;
        let mut guard = self.current.write().expect("TLS config lock poisoned");
        *guard = next;
        Ok(())
    }

    fn try_reload(&self, reason: &str) -> bool {
        match self.reload() {
            Ok(()) => {
                info!(reason, "Reloaded TLS listener certificates");
                true
            }
            Err(err) => {
                error!(
                    reason,
                    error = %err,
                    "Failed to reload TLS certificates; keeping previous configuration"
                );
                false
            }
        }
    }

    /// Spawn a background task that reloads certificates on `SIGHUP` or file mtime changes.
    pub fn spawn_reload_watcher(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        const MAX_RELOAD_RETRIES: u8 = 5;

        tokio::spawn(async move {
            let mut last_mtimes = file_mtimes(&self.config);
            let mut consecutive_failures: u8 = 0;
            let mut exhausted_mtimes: Option<FileMtimes> = None;
            let mut interval = tokio::time::interval(RELOAD_POLL_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume the immediate first tick so we only check after the interval.
            interval.tick().await;

            #[cfg(unix)]
            let mut sighup =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();

            let check_mtime =
                |last_mtimes: &mut FileMtimes,
                 consecutive_failures: &mut u8,
                 exhausted_mtimes: &mut Option<FileMtimes>| {
                    let current_mtimes = file_mtimes(&self.config);
                    if current_mtimes != *last_mtimes
                        && exhausted_mtimes.as_ref() != Some(&current_mtimes)
                    {
                        if self.try_reload("file change") {
                            *last_mtimes = current_mtimes;
                            *consecutive_failures = 0;
                            *exhausted_mtimes = None;
                        } else {
                            *consecutive_failures = consecutive_failures.saturating_add(1);
                            if *consecutive_failures >= MAX_RELOAD_RETRIES {
                                *exhausted_mtimes = Some(current_mtimes);
                                *consecutive_failures = 0;
                            }
                        }
                    }
                };

            loop {
                #[cfg(unix)]
                {
                    let sighup_fut = async {
                        match sighup.as_mut() {
                            Some(sig) => sig.recv().await,
                            None => std::future::pending::<Option<()>>().await,
                        }
                    };

                    tokio::select! {
                        Some(()) = sighup_fut => {
                            if self.try_reload("SIGHUP") {
                                last_mtimes = file_mtimes(&self.config);
                                consecutive_failures = 0;
                                exhausted_mtimes = None;
                            }
                        }
                        _ = interval.tick() => {
                            check_mtime(&mut last_mtimes, &mut consecutive_failures, &mut exhausted_mtimes);
                        }
                    }
                }

                #[cfg(not(unix))]
                {
                    interval.tick().await;
                    check_mtime(
                        &mut last_mtimes,
                        &mut consecutive_failures,
                        &mut exhausted_mtimes,
                    );
                }
            }
        })
    }
}

type FileMtimes = (Option<SystemTime>, Option<SystemTime>, Option<SystemTime>);

fn file_mtime(path: &str) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn file_mtimes(cfg: &ListenTlsConfig) -> FileMtimes {
    (
        file_mtime(&cfg.cert_file),
        file_mtime(&cfg.key_file),
        cfg.client_ca.as_deref().and_then(file_mtime),
    )
}

/// Serve an Axum `Router` over TLS using `tokio-rustls` and `hyper-util`,
/// with automatic certificate reloading via `TlsListenerState`.
pub async fn serve_tls(
    listener: TcpListener,
    tls_state: Arc<TlsListenerState>,
    app: Router,
) -> Result<()> {
    let _watcher = tls_state.clone().spawn_reload_watcher();

    loop {
        let (stream, peer_addr) = listener.accept().await?;
        let acceptor = TlsAcceptor::from(tls_state.current_config());
        let app = app.clone();

        tokio::spawn(async move {
            let tls_stream = match acceptor.accept(stream).await {
                Ok(s) => s,
                Err(err) => {
                    debug!(%peer_addr, error = %err, "TLS handshake failed");
                    return;
                }
            };

            let io = TokioIo::new(tls_stream);
            let service = TowerToHyperService::new(app);

            if let Err(err) = HyperServerBuilder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(io, service)
                .await
            {
                debug!(%peer_addr, error = %err, "HTTPS connection error");
            }
        });
    }
}
