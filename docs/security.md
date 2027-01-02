# MPL security architecture

## Request checks and trust boundaries

| What could go wrong? | What the proxy checks | What the operator supplies |
| --- | --- | --- |
| A client submits data outside the contract. | For requests parsed as MPL envelopes, the proxy can validate the payload against its SType schema and evaluate the SType's assertions. Strict mode blocks an invalid request before forwarding. [Request handling](../crates/mpl-proxy/src/proxy.rs) | Select the schema, assertions and mode. Review free-text content separately from its JSON type. |
| A message changes in transit. | If an envelope includes `sem_hash`, the proxy recomputes BLAKE3 over the canonical payload and compares the values. The hash covers the payload only. [Hash function](../crates/mpl-protocol/src/hash.rs) and [comparison](../crates/mpl-proxy/src/proxy.rs) | Use a trusted reference digest when checking an archived payload. Configure TLS for the listener and HTTPS upstreams. The proxy supports client certificates on both connections. [TLS configuration](../crates/mpl-proxy/src/tls.rs) |
| A caller claims another agent's identity. | Envelope provenance can carry an agent name and an optional `signature` string. MPL has no envelope signer or signature verifier. For tool-call records, the proxy resolves the actor from a configured ID or header. [Envelope fields](../crates/mpl-protocol/src/envelope.rs) and [actor resolution](../crates/mpl-proxy/src/integrations/actor.rs) | Authenticate callers. If using an actor header, have a trusted intermediary overwrite it with the authenticated identity. |
| A tool call needs approval. | When configured, the closegate integration requests a gate decision before forwarding the call. The proxy can refuse the call on a denial or a gate error. [Gate implementation](../crates/mpl-proxy/src/integrations/closegate.rs) and [request handling](../crates/mpl-proxy/src/proxy.rs) | Select the calls subject to the gate and define the approval policy in closegate. |

## Audit and incident review

The QoM recorder stores timestamped evaluation events in `qom_events.jsonl`. Operators can configure rotation by size, retention by age and export to stdout or stderr. The writer counts failed writes. Monitor that count and protect retained copies if a review depends on a complete history. [Event fields](../crates/mpl-proxy/src/qom_recorder.rs) and [audit writer](../crates/mpl-proxy/src/audit.rs)

With `mpl.proof_records_dir` set, the proxy can also write a proof record for an MCP tool call. It includes the tool, a digest of its arguments, the forwarding decision and available gate results. Use `mpl verify-record` to check the record against its stored SHA-256 digest. For evidence of who produced a record or whether records are missing, retain an independently protected copy and the corresponding identity logs. [Record writer](../crates/mpl-proxy/src/integrations/proof_records.rs) and [CLI verifier](../crates/mplx/src/commands/verify_record.rs)

<a id="5-secure-registry-operations"></a>

## Registry and build controls

The registry API exposes read routes for schemas, metadata and search. Treat the registry contents loaded by the proxy as trusted configuration. CI runs registry lint, registry conformance and a Rust dependency audit. These checks cover schema and fixture errors and known Rust dependency advisories. [Registry routes](../crates/mpl-registry-api/src/routes.rs), [proxy registry loader](../crates/mpl-proxy/src/proxy.rs) and [CI jobs](../.github/workflows/ci.yaml)

## Planned controls

These are gaps identified by the [enterprise readiness checklist](enterprise-readiness.md). The checklist tracks gaps without a dedicated implementation issue.

| Status | Control | Tracking issue |
| --- | --- | --- |
| **Planned** | Ed25519 envelope signing and verification, with registry publication and revocation of agent keys | [Readiness checklist #25](https://github.com/esploro-group/mpl/issues/25) |
| **Planned** | CODEOWNERS review for registry changes, signed registry artifacts and HSM/KMS storage for signing keys | [Readiness checklist #25](https://github.com/esploro-group/mpl/issues/25) |
| **Planned** | Reproducible release builds | [Readiness checklist #25](https://github.com/esploro-group/mpl/issues/25) |
| **Planned** | Image SBOM and build provenance | [Image deliverables #21](https://github.com/esploro-group/mpl/issues/21) and [remaining readiness gap #25](https://github.com/esploro-group/mpl/issues/25) |
| **Planned** | Continuous scanning across registry artifacts and SDK dependencies | [Readiness checklist #25](https://github.com/esploro-group/mpl/issues/25) |

For examples of how a firm can use the records in a review, see the [regulatory evidence mapping](regulated-enterprise-value.md).
