# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **`examples/finance-stack`**: one command runs mpl with closegate, regulus and
  regulog in front of a demo ledger, and shows an allowed call, a call held for
  sign-off, redaction, and verified records
  ([#35](https://github.com/esploro-group/mpl/issues/35)).
- **QoM audit logs** rotate by size, support optional retention and JSONL
  export to stdout or stderr, and expose write failures through the
  `mpl_qom_audit_write_failures_total` Prometheus counter ([#23](https://github.com/esploro-group/mpl/issues/23)).

### Changed
- Revised the security and regulatory guides to link controls to source, identify planned work, and map regulatory reviews to the records MPL produces (#74).
- **Integration tests run against the current MCP and A2A Rust SDKs, and `.cargo/audit.toml`
  suppresses nothing.** The MCP tests were pinned to rmcp 0.8 and the A2A tests to a2a-rs 0.1;
  they now run against rmcp 3.17.1 and a2a-rs 0.13 with their assertions unchanged. 0.13 has no
  `DefaultRequestProcessor`, so the A2A test agent is now a `Responder` behind
  `ResponderMessageHandler`, and its echo waits rather than completing at once — 0.13 refuses a
  message or a cancel for a task that has already finished. a2a-rs 0.13 uses reqwest 0.13 and
  rustls 0.23, which retires the reqwest 0.11 chain entirely: every previous ignore is gone and
  `cargo audit` passes with an empty list, leaving only four upstream "unmaintained" warnings that
  do not fail the build (#53).
- **Moved to esploro-group.** The repository now lives at
  github.com/esploro-group/mpl (the tokenshore URLs redirect). Documentation
  moves to docs.esploro.group/mpl and the website to mpl.esploro.group.
- **README rewritten finance-first**: a plain-language lead, how mpl fits with
  closegate, regulus and regulog (#32, #33, #34), honest limits, and install
  instructions that work today (from source; the SDKs are not on registries yet).
- **Documentation theme** uses the Esploro palette and serif headings.
- **CLI reference install section** now gives the Cargo install that works,
  instead of Homebrew, Go and release-binary routes that do not exist.

### Fixed
- **Tool-call gates check every call in a batch, bare or inside an MPL envelope.**
  closegate, carveout and regulus read a JSON-RPC batch carried as an envelope's
  `payload` (and envelopes nested in envelopes or in batch items) the same way as
  a bare batch, so a batch with a gated `tools/call` is refused whole. A batch
  that cannot be read, because it is empty or holds an item that is not a JSON
  object, is refused too (`UNREADABLE_BATCH`) instead of being forwarded.
- **`transport.max_body_size` is enforced.** The proxy read request bodies of any
  size into memory and ignored the setting. A body over the limit, with or without
  `Content-Length`, now gets `413 Payload Too Large` (`E-PAYLOAD-TOO-LARGE`) and
  is not parsed, recorded or forwarded
  ([#70](https://github.com/esploro-group/mpl/issues/70)).
- **JSON Schema dialect mismatch.** The registry, README and documentation all
  declare JSON Schema 2020-12, but `SchemaValidator` called
  `.with_draft(Draft::Draft7)`, which takes precedence over a schema's own
  `$schema` keyword. Every 2020-12 schema in the registry was therefore being
  validated as Draft 7, silently ignoring 2020-12-only keywords. The validator
  now honours `$schema` when it names a recognised dialect and defaults to
  2020-12 when it does not.
  - The `draft202012` feature is now enabled on the `jsonschema` dependency;
    without it the `Draft202012` variant is not compiled in at all.
  - `$schema` values that are *not* dialect URIs (several registry documents use
    `$schema` for an MPL document type, e.g. `https://mpl.dev/schemas/
    assertions.json`) no longer fall through to the crate's Draft 7 default.
  - `format` assertion is now enabled explicitly. 2020-12 downgrades `format`
    from an assertion to an annotation, and 23 registry schemas rely on it, so
    without this the dialect fix would have silently stopped validating
    `date-time`, `email` and `uri`.
- **TypeScript SDK validated 2020-12 schemas as draft-07.** `schema-validator.ts`
  imported Ajv's default export, which is the draft-07 class. It now uses
  `ajv/dist/2020` with `validateFormats: true`, matching the Rust core.
- **The TypeScript SDK type-checks again.** `MplError` takes `(code, message)`,
  but `client.ts` passed a message only in three places, so `tsup --dts` could
  not build and failures surfaced at runtime as an error with no message. All
  three calls now pass `E-MPL-UNKNOWN`, the default the Python SDK uses. The
  twelve unrelated type errors that also blocked `npm run build` are cleared
  ([#5](https://github.com/esploro-group/mpl/issues/5)).


### Added
- **carveout tool-call gate.** With a `carveout:` section in the proxy config, mpl runs
  carveout's `check_action` over its MCP stdio server before forwarding a matching
  `tools/call`: `compliant` forwards, `violation` returns an `isError` result naming the rule
  ids and citations, `escalate` holds the call for a person, and an unreachable or unreadable
  answer fails closed. The verdict, rule ids and `decision_id` are recorded in the interaction
  record. carveout's packs are unreviewed drafts: a verdict is not legal advice (#43).
- **The proxy image runs as non-root, and the chart gives it a writable data directory.** The
  `Dockerfile` creates the UID 1000 user the chart's `runAsNonRoot` needs, owns `/app` and a
  `/app/.mpl` data directory, and ends with `USER 1000`; the chart mounts an `emptyDir` there so
  QoM history is writable while the root filesystem is read-only. Nothing is published to a
  registry: build the image and set `image.repository` (see the README). **Upgrading:** a data
  volume written by the old, root image is owned by root — `chown -R 1000:1000` it once, or start
  with an empty volume, before upgrading, or the non-root process cannot write its history (#21).
- **CI: TypeScript SDK job.** `npm ci`, `npm run typecheck`, `npm test` and
  `npm run build` on Node 18 and 20, as a matrix, with npm downloads cached
  from `typescript/package-lock.json`, so a change in `typescript/` is caught
  in CI rather than in review (#6).
- **closegate tool-call gate in the proxy.** With a `closegate:` section in the
  proxy config, mpl asks closegate's `POST /gate/tool-call` before forwarding a
  matching MCP `tools/call`, and forwards it only on `allow`. `deny` and
  `requires_human_approval` come back as an MCP tool result with
  `isError: true`, in the wording of closegate's own hook (rule text, audit row,
  request id and the approve-then-retry-once instruction). It fails closed:
  closegate unreachable, a timeout, a non-2xx answer, an unreadable body or an
  unknown decision all block the call. The actor is sent in `X-Actor-Id` from
  the config or a deployment-set header, never from tool arguments. Each
  decision is added to the QoM event log. Off unless configured. See
  "Gate MCP tool calls with closegate" in the guides.
- **regulus control plane in the proxy** (#34). A `regulus:` config section
  (`url`, `token_env`, `context` with the regulus `CallContext` fields,
  `timeout_ms`) turns it on; without it nothing changes. Each MCP
  `tools/call` is checked with `POST /v1/check` phase `tool` (kill switch,
  identity expiry, policy) before it is forwarded; a refusal comes back as an
  `isError` tool result with regulus's message and clause, and `halt` also
  ends the MCP session. Argument, result and validation-error strings are
  redacted before the QoM event log and learning samples store them, and the
  call is recorded with `POST /v1/audit/events` (`tool_execution`, argument
  names and `arguments_sha256` only). Every error fails closed. Redaction
  uses the `model_output` phase until regulus has a phase for tool data
  (esploro-group/regulus#411). regulus decides before closegate's gate and
  uses closegate's actor as `agent_name`; its decisions ride on
  `GateOutcome.regulus`. A config file with a `regulus:` section that
  cannot be loaded is now an error instead of a silent fallback to defaults.
- **regulog proof records (#32).** `mpl_core::proof_record` builds, writes and
  verifies records in regulog's proof-record format, byte-for-byte compatible
  with regulog's Python `canonical_json` / `record_sha256` (own JSON parser and
  writer, Python `repr` float formatting). The proxy writes one `mpl.interaction`
  record per MCP `tools/call` when `mpl.proof_records_dir` (or
  `MPL_PROOF_RECORDS_DIR`, or `mpl proxy --proof-records DIR`) is set; off by
  default, fails closed when set. New `mpl verify-record <file> [--json]` with
  regulog's outcomes (valid, tampered, no hash) and exit codes. Cross-language
  fixtures written by regulog's own `write_proof` live in
  `crates/mpl-protocol/tests/fixtures/regulog/` with the script that made them,
  and a new CI job checks Rust-written records with regulog's `verify_record`.
  The BLAKE3 semantic hash is unchanged. Records carry the closegate gate's
  decision (`verdict.closegate`: decision, decided_by, reason, rule_source,
  audit_id, request_id), including for calls the gate blocks.
  With regulus on, records carry `verdict.regulus`, only the redacted copy of
  the arguments (`inputs.redacted_arguments`) and redacted validation errors,
  and the record's `record_sha256` goes on the regulus `tool_execution` audit
  event. Calls regulus or closegate refuse get a record too.
- **One actor source for every integration.** A new top-level `actor:` config
  (`id`, `header_from`) is used by the closegate gate, regulus (`agent_name`)
  and the proof record alike, through `integrations::actor`.
  `closegate.actor_id` / `actor_header_from` still work and take precedence as
  a pair. The actor is never taken from tool arguments.
- **One `arguments_sha256`.** regulus's audit event and the proof record share
  `mpl_core::proof_record::arguments_sha256`, over regulog's canonical JSON
  (`ensure_ascii=False`, Python float formatting). Before this, the regulus
  hash escaped non-ASCII and used serde_json's float format, so it differed
  from regulog's canonical bytes for non-ASCII text or floats such as `1e-07`.
- `crates/mpl-protocol/tests/registry_dialect_test.rs`: walks the real
  `registry/` tree and asserts every schema document compiles through
  `SchemaValidator`, and that none declares an unsupported JSON Schema dialect.
- Dialect regression tests in `validation.rs` covering: a declared 2020-12
  schema, an absent `$schema`, an explicitly declared Draft 7 schema, a
  non-dialect `$schema` value, and continued `format` assertion.
- `mpl_core::util::expand_tilde(&str) -> PathBuf` shared utility with unit tests.
- 16 integration tests for `mpl-registry-api` covering every handler, the
  cache, the state path helpers, and the error → HTTP status mapping.
- `cargo-audit` step in CI plus `.cargo/audit.toml` with per-advisory rationale
  for transitive vulns we cannot patch from this repo.
- READMEs for `examples/demo-server/` and `examples/tutorials/`.
- New `mpl-bench` workspace crate as a research/eval harness (`publish = false`).
- `.github/workflows/release.yaml`: tag-triggered publish to crates.io after
  re-running every CI gate.
- `RELEASE.md`: documented release process.
- Criterion benchmarks for protocol hot paths (`semantic_hash`, `qom_compute`).
  Reference numbers on commodity hardware: small payload hash ~1.8 µs,
  medium payload hash ~39 µs, QoM compute over finance Transfer ~134 µs.

### Changed
- Bumped `pyo3` `0.22` → `0.29`. The full migration is in: `IntoPy`/`PyObject`/
  `Python::with_gil`/`PyDict::new_bound` are replaced with
  `IntoPyObjectExt::into_py_any` / `Py<PyAny>` / `Python::attach` / `PyDict::new`;
  `Clone`-deriving `#[pyclass]` types opt in to the future `FromPyObject`
  derive via the `from_py_object` attribute. This permanently closes
  `RUSTSEC-2026-0176` (PyList/PyTuple nth out-of-bounds) and
  `RUSTSEC-2026-0177` (PyCFunction Sync bound).
- Bumped `prometheus` `0.13` → `0.14` so we drop the vulnerable `protobuf 2.x`.
- `mpl-registry-api` dev-dep `reqwest` `0.11` → workspace `0.12`.
- `mpl-proxy` `data_dir` fallback now expands `~/` via
  `mpl_core::util::expand_tilde`. Previously the literal `Path::new("~/.mpl")`
  created an actual `~/.mpl/` subdirectory wherever the binary was invoked.
- Every non-test `.unwrap()` in the workspace replaced with
  `.expect("rationale")` so the panic-impossibility invariant is documented in
  code.
- README badges: stale hard-coded test count replaced with a live CI badge,
  added a `cargo-audit` badge.

### Fixed
- CI is green on every gate: `cargo fmt --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  `cargo test --workspace` (**215 passed, 0 failed**), `cargo audit`.

## [0.1.2] - prior

Versioned releases prior to this changelog were not annotated; see
`git log v0.1.2..HEAD` for the cumulative diff.
