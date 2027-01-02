# Enterprise Readiness Checklist

This checklist is for platform, security, and compliance teams evaluating mpl before putting it in front of production agent and MCP traffic. It covers the items in issue [#25](https://github.com/esploro-group/mpl/issues/25). Each item states what to check, how to verify it in this repository, and the source, CI result, or tracking issue.

Statuses reflect commit `980f812` and the public GitHub state on 2027-01-02. Re-verify before relying on a status.

This is an engineering checklist, not a certification, attestation, or legal opinion. mpl records and enforces what you configure; it does not make a deployment compliant with any regulatory regime (see [README.md](https://github.com/esploro-group/mpl/blob/main/README.md), line 63).

## Status definitions

| Status | Meaning |
| --- | --- |
| **IMPLEMENTED** | The capability exists in the repository and can be checked with the listed source, test, or CI evidence. |
| **PARTIALLY IMPLEMENTED** | Part of the capability exists, but a named gap remains. |
| **NOT IMPLEMENTED** | No implementation was found. |
| **NOT VERIFIED** | The repository or public API does not provide enough evidence to confirm the item, or the required check was not run. |

## Status summary

| # | Checklist item | Status | Tracking or evidence |
| --- | --- | --- | --- |
| 1 | MIT licence; CHANGELOG | PARTIALLY IMPLEMENTED | [LICENSE](https://github.com/esploro-group/mpl/blob/main/LICENSE), [CHANGELOG.md](https://github.com/esploro-group/mpl/blob/main/CHANGELOG.md) |
| 2 | `cargo audit` job in CI | PARTIALLY IMPLEMENTED | [ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml), [#3](https://github.com/esploro-group/mpl/issues/3) |
| 3 | Threat model and security architecture | PARTIALLY IMPLEMENTED | [docs/security.md](https://github.com/esploro-group/mpl/blob/main/docs/security.md) |
| 4 | Security policy with private reporting | NOT IMPLEMENTED | [#20](https://github.com/esploro-group/mpl/issues/20) |
| 5 | Open Dependabot alerts resolved | NOT VERIFIED | [#3](https://github.com/esploro-group/mpl/issues/3) |
| 6 | CI green on main | IMPLEMENTED | [#2](https://github.com/esploro-group/mpl/issues/2), [ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml) |
| 7 | SDKs and releases published | NOT IMPLEMENTED | [#4](https://github.com/esploro-group/mpl/issues/4) |
| 8 | Multi-stage Dockerfile with healthcheck | IMPLEMENTED | [Dockerfile](https://github.com/esploro-group/mpl/blob/main/Dockerfile) |
| 9 | Helm chart with HPA, ServiceMonitor, probes, and non-root context | PARTIALLY IMPLEMENTED | [helm/mpl-proxy](https://github.com/esploro-group/mpl/tree/main/helm/mpl-proxy) |
| 10 | Timeouts, retries, connection and rate limits, circuit breaker in config | PARTIALLY IMPLEMENTED | [config.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/config.rs) |
| 11 | Published non-root image with SBOM and provenance | NOT IMPLEMENTED | [#21](https://github.com/esploro-group/mpl/issues/21) |
| 12 | TLS and mTLS for listener and upstreams | IMPLEMENTED | [#22](https://github.com/esploro-group/mpl/issues/22), [tls.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/tls.rs) |
| 13 | Graceful shutdown | NOT IMPLEMENTED | [#24](https://github.com/esploro-group/mpl/issues/24) |
| 14 | Regulatory mapping (SOX, GDPR Art. 22, HIPAA, EU AI Act, UK FCA/PRA) | PARTIALLY IMPLEMENTED | [regulated-enterprise-value.md](https://github.com/esploro-group/mpl/blob/main/docs/regulated-enterprise-value.md) |
| 15 | JSON logs and Prometheus metrics settings | PARTIALLY IMPLEMENTED | [config.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/config.rs), [main.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/main.rs) |
| 16 | Audit record retention, rotation, and export | IMPLEMENTED | [#23](https://github.com/esploro-group/mpl/issues/23), [audit.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/audit.rs) |
| 17 | Dedicated metrics listener serves real proxy metrics | NOT IMPLEMENTED | [#12](https://github.com/esploro-group/mpl/issues/12) |
| 18 | OpenTelemetry export | NOT IMPLEMENTED | [#16](https://github.com/esploro-group/mpl/issues/16) |

## Supply chain and trust

### 1. MIT licence; CHANGELOG - PARTIALLY IMPLEMENTED

- **What to check:** The repository licence is MIT, a CHANGELOG exists, and package metadata declares the same licence.
- **How to verify:** Inspect [LICENSE](https://github.com/esploro-group/mpl/blob/main/LICENSE), [Cargo.toml](https://github.com/esploro-group/mpl/blob/main/Cargo.toml) lines 12-16, and [CHANGELOG.md](https://github.com/esploro-group/mpl/blob/main/CHANGELOG.md). Check the SDK package manifests: [python/pyproject.toml](https://github.com/esploro-group/mpl/blob/main/python/pyproject.toml) and [typescript/package.json](https://github.com/esploro-group/mpl/blob/main/typescript/package.json).
- **Evidence:** `LICENSE` line 1 is MIT. `Cargo.toml` line 15 declares `MIT`. `CHANGELOG.md` follows Keep a Changelog and Semantic Versioning.
- **Gap:** `python/pyproject.toml` line 10 and `typescript/package.json` line 38 declare `Apache-2.0`. The intended licence position needs maintainer clarification. No dedicated open issue was found for this mismatch; it is tracked under the umbrella [#25](https://github.com/esploro-group/mpl/issues/25).

### 2. `cargo audit` job in CI - PARTIALLY IMPLEMENTED

- **What to check:** CI runs a Rust dependency audit, a failure fails the job, and the audit covers the lockfiles used by the project.
- **How to verify:** Inspect [ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml) lines 183-203 and [.cargo/audit.toml](https://github.com/esploro-group/mpl/blob/main/.cargo/audit.toml). Locally run `cargo install cargo-audit --locked && cargo audit`. Check the latest `Security Audit` job in GitHub Actions.
- **Evidence:** The `security-audit` job runs `cargo audit` at line 203. `.cargo/audit.toml` sets `ignore = []`. The latest main CI run `53129701789` on commit `980f812` had a successful `Security Audit` job.
- **Gaps:** Line 200 installs with `cargo install cargo-audit --locked || true`, which can hide an installation failure before the audit step. `cargo audit` covers `Cargo.lock` only; no Python or TypeScript dependency audit job exists. There is no `.github/dependabot.yml` or Renovate configuration. [#3](https://github.com/esploro-group/mpl/issues/3) tracks the open Dependabot alert gap. No dedicated open issue was found for masking the install step or auditing the non-Rust lockfiles.

### 3. Threat model and security architecture - PARTIALLY IMPLEMENTED

- **What to check:** The threat model and security architecture describe controls that exist, and clearly separate implemented controls from planned ones.
- **How to verify:** Compare [docs/security.md](https://github.com/esploro-group/mpl/blob/main/docs/security.md) with source. Search for signing, key verification, governance, and supply-chain implementations with the commands in [Verification commands](#verification-commands).
- **Evidence:** `docs/security.md` exists and covers actors, attack vectors, transport assumptions, and operational guidance.
- **Gaps:** Several sections describe controls that are not implemented or evidenced in this repository:
  - Optional signatures, Ed25519 signing and verification, registry-published agent keys, and key revocation are described at lines 63-65, 122-123, 133-142, 188, 193, and 227. The envelope has an optional `signature: Option<String>` field only ([envelope.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-protocol/src/envelope.rs) lines 155-157); no signing or verification implementation was found.
  - CODEOWNERS governance is described at lines 35, 101, and 147. No `.github/CODEOWNERS` file exists.
  - Signed registry artifacts, reproducible builds and SBOMs, continuous scanning, and HSM/KMS key storage are described at lines 99-102, 140, and 243. No implementation or CI step for these was found.
  - The compliance statements at lines 196-220 are not supported by certification or deployment evidence.
- **Tracking:** No dedicated open issue was found for reconciling these statements; it is tracked under [#25](https://github.com/esploro-group/mpl/issues/25).

### 4. Security policy with private reporting - NOT IMPLEMENTED

- **What to check:** A `SECURITY.md` exists, states supported versions and a private reporting route, and the GitHub repository private vulnerability reporting setting is enabled.
- **How to verify:** Check whether `SECURITY.md` exists. Check the GitHub private reporting setting with `gh api repos/esploro-group/mpl/private-vulnerability-reporting` using an authenticated account.
- **Evidence:** No `SECURITY.md` exists. The repository's [README.md](https://github.com/esploro-group/mpl/blob/main/README.md) line 372 links to `SECURITY.md`; that link is broken. Only three workflow files exist under `.github/workflows`.
- **Tracking:** [#20](https://github.com/esploro-group/mpl/issues/20) is open. The GitHub private vulnerability reporting setting was not independently verified because this audit used unauthenticated public API access only.

### 5. Open Dependabot alerts resolved - NOT VERIFIED

- **What to check:** Dependabot alerts are reviewed, critical and high alerts are resolved, and dependency updates are automated or otherwise tracked.
- **How to verify:** With an authenticated GitHub account, run `gh api repos/esploro-group/mpl/dependabot/alerts --paginate`. Check whether `.github/dependabot.yml` or a Renovate configuration exists. Run `cargo audit` for the Rust lockfile.
- **Evidence:** [#3](https://github.com/esploro-group/mpl/issues/3) is open and its title reports 109 open Dependabot alerts across Rust, Python, and TypeScript lockfiles. No `.github/dependabot.yml` or Renovate configuration exists. The latest CI Rust `Security Audit` job passed, and [CHANGELOG.md](https://github.com/esploro-group/mpl/blob/main/CHANGELOG.md) lines 20-28 record an empty Rust audit ignore list with four upstream unmaintained warnings.
- **Gap and limits:** The alert count and per-ecosystem status were not independently verified because Dependabot alert data requires authentication. The issue body also contains statements that predate the move to `esploro-group`. This item is not verified and not resolved.

### 6. CI green on main - IMPLEMENTED

- **What to check:** The latest CI run on `main` succeeds across Rust, Python, TypeScript, registry conformance, regulog compatibility, security audit, and Docker build.
- **How to verify:** Open the repository Actions page for [ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml), or use the `gh run list` command in [Verification commands](#verification-commands). Run the Rust checks locally with `cargo fmt`, `cargo clippy`, and `cargo test`.
- **Evidence:** Issue [#2](https://github.com/esploro-group/mpl/issues/2) is closed. Run `53129701789` on commit `980f812` completed successfully with all eight jobs successful: Rust Tests, Python Tests, TypeScript Tests (Node 18 and Node 20), Registry Conformance, regulog Proof Record Compatibility, Security Audit, and Docker Build.
- **Quality-gate caveats:** TypeScript lint is deliberately not run because the repository has no ESLint config ([ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml) lines 120-122). The Python job runs tests only and has no lint or dependency audit step (lines 51-77). No SAST, secret scanning, or container image scanning job exists. The `cargo-audit` installation step is masked as noted in item 2. CI green does not mean these additional gates are present.

### 7. SDKs and releases published - NOT IMPLEMENTED

- **What to check:** Python and TypeScript SDKs are available from their package registries, crates are published, and GitHub releases exist.
- **How to verify:** Inspect [README.md](https://github.com/esploro-group/mpl/blob/main/README.md) line 183 and [release.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/release.yaml). Check workflow runs and releases with `gh run list --repo esploro-group/mpl --workflow release.yaml` and `gh release list --repo esploro-group/mpl`.
- **Evidence:** `README.md` says the SDKs are not on PyPI or npm yet. The release workflow publishes five crates and creates a GitHub release only (lines 58-92); it has no Python or TypeScript registry publishing step. The public API reported zero runs for `release.yaml` and zero GitHub releases.
- **Tracking:** [#4](https://github.com/esploro-group/mpl/issues/4) is open.

## Deploy on infrastructure

### 8. Multi-stage Dockerfile with healthcheck - IMPLEMENTED

- **What to check:** The image is built in multiple stages, runs as a non-root user, and defines a healthcheck.
- **How to verify:** Inspect [Dockerfile](https://github.com/esploro-group/mpl/blob/main/Dockerfile). Run `docker build -t mpl-proxy .` and inspect the image user and healthcheck with `docker inspect mpl-proxy`.
- **Evidence:** The builder stage is `rust:1-bookworm` (line 7) and the runtime stage is `debian:bookworm-slim` (line 19). The image creates UID 1000 and switches to `USER 1000` (lines 30-31, 51). The healthcheck calls `http://localhost:9443/health` (lines 57-58). The latest CI `Docker Build` job built the image with `push: false` ([ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml) lines 206-222).
- **Caveats:** Base images use floating tags rather than digest pins. `EXPOSE 9443 9100` (line 54) lists port 9100, but `mpl-proxy` does not bind a separate metrics port; see items 9, 15, and 17. This audit did not run a local Docker build or image scan; the CI build result is the build evidence.

### 9. Helm chart with HPA, ServiceMonitor, probes, and non-root context - PARTIALLY IMPLEMENTED

- **What to check:** The chart renders HPA, ServiceMonitor, probes, and a non-root security context; values that are documented actually have templates; the default image and scrape port work; production-hardening options are present.
- **How to verify:** Inspect [helm/mpl-proxy](https://github.com/esploro-group/mpl/tree/main/helm/mpl-proxy). On a machine with Helm installed, run `helm lint helm/mpl-proxy` and `helm template mpl-proxy helm/mpl-proxy`. Do not treat this audit as having verified chart rendering; Helm was not available in the audit environment.
- **Evidence:** [deployment.yaml](https://github.com/esploro-group/mpl/blob/main/helm/mpl-proxy/templates/deployment.yaml) defines container security context, ports, liveness and readiness probes, resource requests/limits, and TLS/secret mounts. [hpa.yaml](https://github.com/esploro-group/mpl/blob/main/helm/mpl-proxy/templates/hpa.yaml) and [servicemonitor.yaml](https://github.com/esploro-group/mpl/blob/main/helm/mpl-proxy/templates/servicemonitor.yaml) exist. [values.yaml](https://github.com/esploro-group/mpl/blob/main/helm/mpl-proxy/values.yaml) sets `runAsNonRoot: true`, `runAsUser: 1000`, and `readOnlyRootFilesystem: true` (lines 33-39). The chart provides emptyDir mounts for `/tmp` and `/app/.mpl` (deployment lines 78-101).
- **Gaps:**
  - The default image repository is `ghcr.io/esploro-group/mpl-proxy` (values lines 4-6), but no image is published by the repository (item 11).
  - ServiceMonitor scrapes, and Service exposes, the `metrics` port at 9100 (values lines 24-26, 90-91, 103; servicemonitor lines 18-22), but `mpl-proxy` binds only `transport.listen` (default 9443). Scrapes against 9100 will fail unless the process is changed or a separate exporter is supplied. See items 15 and 17.
  - `values.yaml` defines `ingress` (lines 105-115) and `networkPolicy` (lines 166-169), but the templates directory contains no Ingress or NetworkPolicy template.
  - There is no PodDisruptionBudget template, no startupProbe, and no `terminationGracePeriodSeconds` setting.
- **Tracking:** Related to [#12](https://github.com/esploro-group/mpl/issues/12), [#21](https://github.com/esploro-group/mpl/issues/21), and [#24](https://github.com/esploro-group/mpl/issues/24). No dedicated open issue was found for the missing Ingress/NetworkPolicy templates or other chart hardening gaps.

### 10. Timeouts, retries, connection and rate limits, circuit breaker in config - PARTIALLY IMPLEMENTED

- **What to check:** Configured timeouts, retries, body size, connection/rate/pending limits, and circuit-breaker settings are enforced at runtime, not only parsed.
- **How to verify:** Inspect [config.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/config.rs), [tls.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/tls.rs), [proxy.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/proxy.rs), and the integration tests. Run `cargo test -p mpl-proxy --test proxy_e2e_test` and search for setting consumers with the commands in [Verification commands](#verification-commands).
- **Evidence:**
  - Connect, request, and idle timeouts are applied to the upstream HTTP client in `tls.rs` lines 75-79; the fields are in `config.rs` lines 190-200.
  - `max_body_size` is enforced before parsing or forwarding in `proxy.rs` lines 873-885. Tests cover Content-Length, chunked bodies, and bodies at the limit in `crates/mpl-proxy/tests/proxy_e2e_test.rs` lines 338-415.
  - TLS mTLS configuration and fail-closed loading are implemented in `tls.rs`; see item 12.
- **Gaps:** `max_retries` is declared in `config.rs` lines 202-204 but no consumer was found. All `ResourceLimits` fields (`max_connections`, `rate_limit_per_second`, `burst_size`, `max_pending_requests`, `failure_threshold`, `recovery_time_ms`) are declared at lines 516-541, with default and helper methods, but no runtime consumer was found. No circuit breaker implementation was found. Environment overrides apply only `max_connections` and `rate_limit_per_second` (lines 141-151), and those fields are still not enforced.
- **Tracking:** No dedicated open issue was found for the unimplemented retry, resource-limit, and circuit-breaker behavior; it is tracked under [#25](https://github.com/esploro-group/mpl/issues/25).

### 11. Published non-root image with SBOM and provenance - PARTIALLY IMPLEMENTED

- **What to check:** A non-root image is published to a registry and includes an SBOM and provenance attestation; the Helm chart default image is pullable.
- **How to verify:** Inspect [Dockerfile](https://github.com/esploro-group/mpl/blob/main/Dockerfile), [ci.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/ci.yaml), and [release.yaml](https://github.com/esploro-group/mpl/blob/main/.github/workflows/release.yaml). Check registry publication with `docker manifest inspect ghcr.io/esploro-group/mpl-proxy:0.1.0` or a registry-specific inspect command. Search workflows for SBOM, provenance, and attestation steps.
- **Evidence:** The Dockerfile runs as UID 1000 and is covered by the CI `Docker Build` job. The CI job uses `push: false` (ci.yaml lines 215-220). The release workflow publishes crates and creates a GitHub release only; it has no image build, push, SBOM, or provenance step. `README.md` lines 236-237 state that nothing is published to a registry by this project.
- **Gap and status conflict:** Issue [#21](https://github.com/esploro-group/mpl/issues/21) is closed, but the published-image, SBOM, and provenance deliverables are not present in the workflows. The repository evidence does not match the closed issue status. No open issue currently tracks the remaining work; reopen [#21](https://github.com/esploro-group/mpl/issues/21) or open a new issue.

### 12. TLS and mTLS for listener and upstreams - IMPLEMENTED

- **What to check:** TLS can be enabled on the listener and upstream connections, client certificates are verified for mTLS, invalid configuration fails closed, and certificate reload works.
- **How to verify:** Inspect [main.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/main.rs) lines 125-140 and [tls.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/tls.rs). Run `cargo test -p mpl-proxy --test tls_test`.
- **Evidence:** Listener TLS and mTLS are configured in `tls.rs` lines 138-181 using `WebPkiClientVerifier`. Upstream HTTPS, custom CA, client certificate, and `insecure_skip_verify` handling are in lines 70-136. Certificate reload supports SIGHUP and file mtime changes in lines 233-293. Tests in `crates/mpl-proxy/tests/tls_test.rs` cover fail-closed handling, HTTPS listener/upstream with custom CA, mTLS listener rejection, upstream mTLS, and reload behavior (lines 148, 216, 274, 333, 389, and 441).
- **Notes:** TLS is optional and disabled by default. The audit inspected these tests and source; it did not re-run the test suite in this pass. The latest CI `Rust Tests` job passed. Issue [#22](https://github.com/esploro-group/mpl/issues/22) is closed.

### 13. Graceful shutdown - NOT IMPLEMENTED

- **What to check:** The proxy handles SIGTERM/Ctrl-C, stops accepting new requests, drains in-flight requests, and flushes QoM history before exiting; the chart allows enough termination time.
- **How to verify:** Search for shutdown handling and chart termination settings with the commands in [Verification commands](#verification-commands). Read `main.rs` lines 131-141 and `tls.rs` lines 233-293.
- **Evidence:** `main.rs` starts the server with `axum::serve(listener, app).await?` and has no shutdown signal future. Only a SIGHUP TLS certificate reload handler exists (`tls.rs` lines 246-248). No SIGTERM or Ctrl-C handling, draining, or shutdown flush was found. The Helm deployment has no `terminationGracePeriodSeconds` field.
- **Tracking:** [#24](https://github.com/esploro-group/mpl/issues/24) is open.

## Audit, compliance, and operations

### 14. Regulatory mapping (SOX, GDPR Art. 22, HIPAA, EU AI Act, UK FCA/PRA) - PARTIALLY IMPLEMENTED

- **What to check:** A mapping exists, distinguishes examples from evidence, and does not claim compliance; the README's compliance disclaimer is respected.
- **How to verify:** Read [docs/regulated-enterprise-value.md](https://github.com/esploro-group/mpl/blob/main/docs/regulated-enterprise-value.md), [docs/security.md](https://github.com/esploro-group/mpl/blob/main/docs/security.md) lines 196-220, and [README.md](https://github.com/esploro-group/mpl/blob/main/README.md) line 63. Look for certification, attestation, audit reports, or benchmark artifacts in the repository.
- **Evidence:** `docs/regulated-enterprise-value.md` exists and maps SOX, GDPR Art. 22, HIPAA, EU AI Act, and UK FCA/PRA topics to MPL features. However, it contains definitive compliance and value claims, including "satisfies" at lines 197 and 266, "100%" completeness at lines 814, 864, 927, and 1077, time/cost reduction claims at lines 138, 197, 266, 343, 444, 533, 616, 704, 719, and 1233, and compliance conclusions at lines 1140-1144 and 1290-1302. The README states that mpl does not make a deployment compliant with any regime. No certification or attestation evidence was found.
- **Status:** Mapping discussion exists, but it is not compliance evidence and must not be presented as such. No dedicated open issue was found for reconciling the document's claims; it is tracked under [#25](https://github.com/esploro-group/mpl/issues/25).

### 15. JSON logs and Prometheus metrics settings - PARTIALLY IMPLEMENTED

- **What to check:** `observability.logs`, `log_format`, `log_level`, and `metrics_port` are parsed and actually change runtime behavior; Prometheus metrics reflect proxy activity.
- **How to verify:** Inspect `config.rs` lines 402-440 and environment overrides at lines 125-139; inspect `main.rs` lines 56-71, 95-123, and 131-141; inspect [handlers.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/handlers.rs) lines 34-93. Run the runtime reproduction in [Verification commands](#verification-commands).
- **Evidence:** `ObservabilityConfig` defines the fields, and `MetricsFormat::Prometheus`, `LogOutput`, `LogFormat`, and `LogLevel` enums exist. `handlers::metrics` emits real proxy metrics including `mpl_requests_total`, schema validation counters, pass rates, handshake counter, downgrade rate, and audit write failures. The proxy serves `/metrics` on the main listener (`main.rs` line 102).
- **Confirmed mismatches:**
  - **Logging settings are ignored.** `main.rs` builds a JSON tracing subscriber with level `INFO` or `DEBUG` selected only by `--verbose`, before loading the config file (lines 56-71). `observability.logs`, `log_format`, and `log_level` are parsed but not consumed by the logger; the same is true of the `MPL_LOG_LEVEL` config override. Runtime verification with `logs: stderr`, `log_format: text`, and `log_level: error` still emitted JSON `INFO` lines on stdout and nothing on stderr.
  - **Metrics port is ignored.** `observability.metrics_port` and `MPL_METRICS_PORT` are parsed, but `mpl-proxy` binds only `transport.listen` (`main.rs` lines 131-141). Runtime verification with `metrics_port: 19100` left 19100 closed while `/metrics` on the main listener returned HTTP 200.
- **Related tracking:** The `mplx` zero-configuration proxy's separate metrics port serves a hard-coded stub ([proxy.rs](https://github.com/esploro-group/mpl/blob/main/crates/mplx/src/commands/proxy.rs) lines 157-176; [#12](https://github.com/esploro-group/mpl/issues/12)). No dedicated open issue was found for the `mpl-proxy` logging setting and `metrics_port` mismatches; they are tracked under [#25](https://github.com/esploro-group/mpl/issues/25).

### 16. Audit record retention, rotation, and export - IMPLEMENTED

- **What to check:** QoM audit records can be retained, rotated by size, expired, and exported; write failures are observable.
- **How to verify:** Inspect [audit.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-proxy/src/audit.rs) lines 61-175 and tests at lines 292-355. Inspect [docs/configuration-reference.md](https://github.com/esploro-group/mpl/blob/main/docs/configuration-reference.md) lines 339-367. Run `cargo test -p mpl-proxy audit`.
- **Evidence:** `AuditLog` rotates `qom_events.jsonl` by `max_file_mb`, enforces optional `retention_days`, and exports JSONL live to stdout or stderr. Tests cover rotation/reload, retention pruning without deleting unrelated files, and failed-write counting while keeping the in-memory event. `mpl_qom_audit_write_failures_total` is emitted by the metrics handler. Issue [#23](https://github.com/esploro-group/mpl/issues/23) is closed.
- **Caveats:** QoM audit records are plain local JSONL files; export is a live stream to stdout or stderr, not a replay of old files. There is no write-once/WORM storage and no hash chain in this path. The published audit-trails guide advertises `hash_chain: true` at [documentation/docs/security/audit-trails.md](https://github.com/esploro-group/mpl/blob/main/documentation/docs/security/audit-trails.md) lines 689-705, but no `hash_chain` setting or implementation exists in the code or configuration schema found by search. A separate proof-record path uses SHA-256 record hashes (`crates/mpl-protocol/src/proof_record.rs` lines 591-671) and `mpl verify-record`; it is not part of QoM audit rotation/export. No dedicated open issue was found for the `hash_chain` documentation mismatch.

### 17. Metrics port serves real proxy metrics - NOT IMPLEMENTED

- **What to check:** A dedicated metrics listener (port 9100 by default or configured `metrics_port`) serves live proxy metrics that Prometheus and the Helm ServiceMonitor can scrape.
- **How to verify:** Run the runtime reproduction in [Verification commands](#verification-commands). Inspect `main.rs` lines 95-123 and 131-141 and `crates/mplx/src/commands/proxy.rs` lines 157-176. Inspect the Helm ServiceMonitor and Service port definitions.
- **Evidence:** Real metrics are served at `/metrics` on the main proxy listener (item 15). `mpl-proxy` does not bind `metrics_port`. The `mplx` proxy command does start a separate server when given a metrics port, but its handler returns the hard-coded string `mpl_requests_total 0` and does not read `ProxyState` (proxy.rs lines 157-176). Helm and ServiceMonitor expect a `metrics` port at 9100, which is not served by `mpl-proxy`. Runtime verification closed 19100 and returned HTTP 200 from `/metrics` on the main port.
- **Tracking:** [#12](https://github.com/esploro-group/mpl/issues/12) is open. This mismatch also affects item 9 and the monitoring docs noted below.

### 18. OpenTelemetry export - NOT IMPLEMENTED

- **What to check:** Configuring `metrics_format: opentelemetry` exports spans/tool-call data and QoM scores over OTLP.
- **How to verify:** Inspect `config.rs` lines 470-476 and search for OpenTelemetry/OTLP usage with the commands in [Verification commands](#verification-commands).
- **Evidence:** `MetricsFormat::OpenTelemetry` is declared in `config.rs` lines 472-476, but no exporter, OTLP client, or other consumer was found. The metrics handler always renders Prometheus text.
- **Tracking:** [#16](https://github.com/esploro-group/mpl/issues/16) is open.

## Confirmed runtime mismatches

A debug `mpl-proxy` built from commit `980f812` was run with `transport.listen: 127.0.0.1:19445`, `observability.metrics_port: 19100`, `logs: stderr`, `log_format: text`, and `log_level: debug` (and separately `log_level: error`). Observed results:

| Check | Result |
| --- | --- |
| `GET http://127.0.0.1:19445/health` | HTTP 200 |
| `GET http://127.0.0.1:19445/metrics` | HTTP 200 with Prometheus metrics |
| Port 19100 (configured `metrics_port`) | Closed / connection failed; `GET http://127.0.0.1:19100/metrics` failed |
| Log destination and format | JSON `INFO` lines on stdout, even with `logs: stderr`, `log_format: text`, and `log_level: error`; stderr was empty |

The runtime evidence came from a debug build in a temporary target directory, not from a release or container image. Reproduce it with the commands below.

## Security and operations documentation caveats

Treat descriptive security and compliance documents as design intent where they conflict with source:

- [docs/security.md](https://github.com/esploro-group/mpl/blob/main/docs/security.md) describes signatures, key distribution and revocation, CODEOWNERS, signed registry artifacts, SBOMs, continuous scanning, HSM/KMS, and compliance conclusions that are not backed by implementation or certification evidence (see item 3).
- [docs/regulated-enterprise-value.md](https://github.com/esploro-group/mpl/blob/main/docs/regulated-enterprise-value.md) makes compliance, completeness, ROI, and time-reduction claims that conflict with [README.md](https://github.com/esploro-group/mpl/blob/main/README.md) line 63 and have no supporting certification or benchmark artifacts in the repository (see item 14).
- [documentation/docs/security/audit-trails.md](https://github.com/esploro-group/mpl/blob/main/documentation/docs/security/audit-trails.md) lines 689-705 advertise `hash_chain: true`; no such setting or implementation exists in `crates/` or configuration (see item 16).
- [documentation/docs/guides/operations/monitoring.md](https://github.com/esploro-group/mpl/blob/main/documentation/docs/guides/operations/monitoring.md) lines 14-29 document metrics on port 9100 and a `metrics:` configuration block. The actual setting is `observability.metrics_port` and it is not consumed by `mpl-proxy`; real metrics are served on the main listener. [documentation/docs/deployment/production-checklist.md](https://github.com/esploro-group/mpl/blob/main/documentation/docs/deployment/production-checklist.md) lines 97 and 266-267 and [documentation/docs/guides/index.md](https://github.com/esploro-group/mpl/blob/main/documentation/docs/guides/index.md) line 103 repeat the 9100 expectation.

## Additional security review items

These are outside the numbered checklist but relevant to a production review:

- The `mpl-proxy` HTTP routes, including `/metrics`, `/health`, `/capabilities`, and the catch-all proxy route, have no authentication layer in `main.rs` lines 95-123. Deployers must supply authentication, network isolation, and TLS at the surrounding layer.
- The registry API router has no authentication or authorization layer, enables permissive CORS (`Any` origin, methods, headers) in [routes.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-registry-api/src/routes.rs) lines 14-18, and joins URL path parameters into filesystem paths without validation in [state.rs](https://github.com/esploro-group/mpl/blob/main/crates/mpl-registry-api/src/state.rs) lines 27-39. Review before exposing it beyond a trusted read-only deployment; no exploit testing was performed.
- The policy engine is disabled by default (`config.rs` lines 360-362 and 385; [mpl-config.yaml](https://github.com/esploro-group/mpl/blob/main/mpl-config.yaml) line 15). Integrations such as closegate, regulus, and carveout are opt-in and fail closed when configured but unreachable; see [README.md](https://github.com/esploro-group/mpl/blob/main/README.md) line 61.

## Gaps without a dedicated open tracking issue

The following gaps were confirmed in this audit, but no dedicated open issue was found for them. They remain under the umbrella [#25](https://github.com/esploro-group/mpl/issues/25) and need separate issues or a reopened issue before implementation:

- SDK licence metadata mismatch (`Apache-2.0` versus root MIT).
- Security architecture and regulatory-mapping documents that overstate implementation or compliance.
- Masked `cargo-audit` installation step and no Python/TypeScript dependency audit job.
- `mpl-proxy` logging settings and `metrics_port` parsed but ignored.
- Retry, connection, rate, pending-queue, and circuit-breaker settings that are configuration-only.
- Missing Ingress and NetworkPolicy Helm templates, PDB, startupProbe, and termination grace settings.
- Published image, SBOM, and provenance work from closed issue [#21](https://github.com/esploro-group/mpl/issues/21).
- `hash_chain: true` audit-trail documentation with no matching implementation.
- Registry API CORS/path-validation review and unauthenticated proxy routes.

## Verification commands

Run repository commands from the repository root.

### Source, tests, and audit

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo build --workspace --all-features
cargo test --workspace --all-features
cargo install cargo-audit --locked
cargo audit
cargo test -p mpl-proxy --test tls_test
cargo test -p mpl-proxy --test proxy_e2e_test
cargo test -p mpl-proxy audit
```

The latest CI run at audit time was `53129701789` on `980f812`; verify current status in GitHub Actions rather than assuming it remains green.

### Search for implementation and docs claims

```bash
rg -n "max_retries|ResourceLimits|failure_threshold|recovery_time_ms|rate_limit_per_second" crates/mpl-proxy/src
rg -n "with_graceful_shutdown|ctrl_c|SIGTERM|terminationGracePeriodSeconds" crates helm
rg -n "hash_chain|ed25519|verify_signature|hsm|kms" crates docs documentation
rg -n "push:|sbom|provenance|attest|ghcr" .github/workflows
rg -n "metrics_port|MPL_METRICS_PORT|MPL_LOG_LEVEL|MPL_LOG_FORMAT" crates/mpl-proxy/src docs documentation
```

### Runtime check for the metrics-port and logging mismatches

Build the debug binary:

```bash
cargo build -p mpl-proxy --locked
```

Create a temporary config outside the repository:

```yaml
transport:
  listen: "127.0.0.1:19445"
  upstream: "127.0.0.1:9"
mpl:
  registry: "./registry"
observability:
  metrics_port: 19100
  logs: stderr
  log_format: text
  log_level: error
```

Start the proxy from the repository root with that config, for example:

```bash
./target/debug/mpl-proxy --config /tmp/mpl-readiness.yaml
```

In another terminal:

```bash
curl -i http://127.0.0.1:19445/health
curl -i http://127.0.0.1:19445/metrics
curl -i --max-time 2 http://127.0.0.1:19100/metrics
```

Expected current behavior: `/health` and `/metrics` return 200 on 19445, port 19100 fails, and startup logs are JSON `INFO` on stdout despite `logs: stderr`, `log_format: text`, and `log_level: error`.

### Helm checks

Run these on a machine with Helm installed:

```bash
helm lint helm/mpl-proxy
helm template mpl-proxy helm/mpl-proxy
```

Helm was not installed in the audit environment, so these checks were not run and chart rendering is unverified.

### Authenticated GitHub checks

These were not run in the audit environment because `gh` was unavailable and unauthenticated API access cannot read the settings. Use an authenticated account with access to the repository:

```bash
gh run list --repo esploro-group/mpl --workflow ci.yaml
gh run list --repo esploro-group/mpl --workflow release.yaml
gh release list --repo esploro-group/mpl
gh api repos/esploro-group/mpl/dependabot/alerts --paginate
gh api repos/esploro-group/mpl/private-vulnerability-reporting
gh api repos/esploro-group/mpl/branches/main/protection
gh api repos/esploro-group/mpl/environments
```

Also inspect repository settings for secret scanning and push protection, and check registry publication/permissions for `ghcr.io/esploro-group/mpl-proxy` in the organization's package settings.

## Evidence limits

- Helm CLI was not installed. `helm lint` and `helm template` were not run; Helm findings are from static inspection of the chart files only.
- GitHub CLI was not installed. Issue states, CI runs, release runs, and releases were checked through unauthenticated public REST API responses. Authenticated settings were not verified: Dependabot alert details and settings, branch protection, environment protection, secret scanning, private vulnerability reporting, and GHCR package existence or permissions.
- This pass did not run the full Rust/Python/TypeScript test suites, a local Docker image build, image scanning, or a Kubernetes deployment. Test and CI evidence is from inspected source/tests and the successful run `53129701789` on `980f812`.
- Runtime observations used a locally built debug binary with a temporary configuration, not a release binary, container image, or Helm deployment.
- Issue states, CI results, and repository contents can change after 2027-01-02; rerun the checks before relying on this page.
