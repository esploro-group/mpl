---
title: Roadmap
---

# Roadmap

This roadmap outlines the development phases of MPL, from the initial MVP through to the long-term vision. It reflects the current state of the project as of version 0.1.0.

## Overview

```mermaid
timeline
    title MPL Development Phases
    section Phase 1
        MVP : Core Protocol
             : Python SDK
             : Sidecar Proxy
             : Registry
    section Phase 2
        Expansion : TypeScript SDK
                  : Registry API
                  : Helm Chart
                  : Policy Engine
    section Phase 3
        Hardening : Conformance Suite
                  : Performance
                  : Documentation
    section 0.2
        Finance runtime layer : regulog records
                              : closegate gate
                              : regulus controls
                              : carveout checks
    section 0.3
        Regulated production : TLS and mTLS
                             : SIEM export
                             : OpenTelemetry
    section Future
        Scale : Vendor Integrations
              : Federation
              : Enterprise
```

---

## Phase 1: MVP :material-check-circle:{ .green } COMPLETE

The foundational phase established the core protocol and primary SDK.

| Milestone | Status | Description |
|-----------|--------|-------------|
| Core protocol implementation | :material-check-circle:{ .green } Complete | Rust implementation of envelope format, SType resolution, and QoM metrics |
| Python SDK | :material-check-circle:{ .green } Complete | PyO3-based bindings providing full protocol access from Python |
| Sidecar proxy | :material-check-circle:{ .green } Complete | Transparent proxy for intercepting and governing agent traffic |
| Registry with pre-seeded STypes | :material-check-circle:{ .green } Complete | Central registry service with initial set of semantic type definitions |
| Schema Fidelity metric | :material-check-circle:{ .green } Complete | Runtime measurement of payload conformance to declared schemas |
| Instruction Compliance metric | :material-check-circle:{ .green } Complete | Runtime measurement of adherence to negotiated instructions |

### Key Deliverables

- **mpl-core crate**: Envelope creation, signing, validation, and SType resolution
- **mpl-proxy crate**: HTTP/gRPC sidecar with transparent interception
- **Python SDK**: `pip install mpl` with full envelope and registry APIs
- **Registry**: Pre-seeded with common agent communication STypes

---

## Phase 2: Expansion :material-check-circle:{ .green } COMPLETE

Phase 2 broadened SDK support, added Kubernetes-native deployment, and introduced the policy engine.

| Milestone | Status | Description |
|-----------|--------|-------------|
| TypeScript SDK | :material-check-circle:{ .green } Complete | Native TypeScript SDK for Node.js and browser environments |
| Registry REST API | :material-check-circle:{ .green } Complete | Full CRUD API for managing STypes programmatically |
| Helm chart for Kubernetes | :material-check-circle:{ .green } Complete | Production-ready Helm chart for deploying MPL components |
| Policy engine | :material-check-circle:{ .green } Complete | Rule-based policy evaluation for envelope governance |
| A2A integration | :material-check-circle:{ .green } Complete | Integration with Google's Agent-to-Agent protocol |

### Key Deliverables

- **TypeScript SDK**: `npm install @mpl/sdk` with full protocol support
- **Registry API**: RESTful endpoints for SType management, search, and versioning
- **Helm chart**: Single-command deployment to Kubernetes clusters
- **mpl-policy crate**: Declarative policy definitions with enforcement hooks
- **A2A bridge**: Envelope wrapping and unwrapping for A2A TaskMessages

---

## Phase 3: Hardening :material-progress-clock:{ .yellow } IN PROGRESS

The current phase focuses on production readiness, conformance testing, and performance optimization.

| Milestone | Status | Description |
|-----------|--------|-------------|
| Conformance suite | :material-progress-clock:{ .yellow } In Progress | 100+ test vectors for protocol compliance verification |
| A2A production hardening | :material-progress-clock:{ .yellow } In Progress | Edge-case handling, retry logic, and failure-mode testing |
| Groundedness metric | :material-progress-clock:{ .yellow } In Progress | Production-ready measurement of factual grounding in payloads |
| Determinism metric | :material-progress-clock:{ .yellow } In Progress | Production-ready measurement of response consistency |
| Performance benchmarking | :material-progress-clock:{ .yellow } In Progress | Systematic latency and throughput measurement across components |
| Documentation site | :material-progress-clock:{ .yellow } In Progress | Comprehensive documentation with guides, reference, and examples |

### Current Focus Areas

!!! info "Active Development"

    The team is currently focused on:

    1. **Conformance suite**: Building a comprehensive set of test vectors that third-party implementations can use to verify protocol compliance
    2. **A2A hardening**: Stress-testing the A2A integration under production load patterns
    3. **Advanced metrics**: Moving Groundedness and Determinism metrics from experimental to production-ready
    4. **Benchmarking**: Establishing baseline performance numbers and identifying optimization opportunities
    5. **This documentation site**: Building out comprehensive guides and reference material

---

## 0.2: the finance runtime layer :material-progress-clock:{ .yellow } IN PROGRESS

mpl becomes the layer between supervised agents and the tools that change financial data. It uses the other esploro-group projects rather than reimplementing them. Every integration is off unless configured, and each fails closed. Tracked in the [0.2 milestone](https://github.com/esploro-group/mpl/milestone/1) and on the [Esploro roadmap board](https://github.com/orgs/esploro-group/projects/1).

| Milestone | Status | Description |
|-----------|--------|-------------|
| regulog proof records | :material-progress-clock:{ .yellow } In Progress | Each tool call is written as a regulog-format record that `regulog verify-record` and `mpl verify-record` can check ([#32](https://github.com/esploro-group/mpl/issues/32)) |
| closegate tool gate | :material-check-circle:{ .green } Complete | Ask closegate's `POST /gate/tool-call` before forwarding a tool call: segregation of duties, materiality, human sign-off ([#33](https://github.com/esploro-group/mpl/issues/33)) |
| regulus control plane | :material-progress-clock:{ .yellow } In Progress | Kill switch, policy check, and PII redaction before anything is stored ([#34](https://github.com/esploro-group/mpl/issues/34)) |
| carveout checks | :material-clock-outline: Planned | Allow, block or escalate with the cited rule, before the gate ([#43](https://github.com/esploro-group/mpl/issues/43)) |
| Desktop agents | :material-clock-outline: Planned | `mpl wrap` in front of stdio MCP servers, for Claude Code, Claude Desktop and Cursor ([#15](https://github.com/esploro-group/mpl/issues/15)) |
| Finance contracts | :material-clock-outline: Planned | Payment instruction, journal entry, money as decimal strings, and tool contracts for closegate and bondfoundry ([#37](https://github.com/esploro-group/mpl/issues/37), [#38](https://github.com/esploro-group/mpl/issues/38), [#39](https://github.com/esploro-group/mpl/issues/39), [#41](https://github.com/esploro-group/mpl/issues/41), [#44](https://github.com/esploro-group/mpl/issues/44)) |
| End-to-end example | :material-clock-outline: Planned | mpl, closegate and regulus together, with the records verified ([#35](https://github.com/esploro-group/mpl/issues/35)) |

On the other side of these integrations: regulus reads mpl records into its evidence ([regulus#412](https://github.com/esploro-group/regulus/issues/412)) and gains a redaction phase for tool calls ([regulus#411](https://github.com/esploro-group/regulus/issues/411)); regulog verifies a whole folder of records at once ([regulog#128](https://github.com/esploro-group/regulog/issues/128)).

---

## 0.3: run it in a regulated firm :material-clock-outline: PLANNED

What a platform team needs to run mpl in production at a bank, broker or fintech: TLS and mTLS ([#22](https://github.com/esploro-group/mpl/issues/22)), graceful shutdown ([#24](https://github.com/esploro-group/mpl/issues/24)), event-log retention and SIEM export ([#23](https://github.com/esploro-group/mpl/issues/23)), OpenTelemetry ([#16](https://github.com/esploro-group/mpl/issues/16)), real proxy metrics ([#12](https://github.com/esploro-group/mpl/issues/12)), measured latency overhead ([#19](https://github.com/esploro-group/mpl/issues/19)), and a CLI reference that matches the binary ([#14](https://github.com/esploro-group/mpl/issues/14)).

mpl produces evidence. It does not make a deployment compliant with SS1/23, DORA, the EU AI Act or any other regime; how the evidence maps to a regime is the firm's decision.

---

## Future

Long-term vision items that are planned but not yet scheduled for a specific phase.

### Native Vendor Integrations

| Item | Description |
|------|-------------|
| A2A vendor integrations | Pre-built connectors for major A2A-compatible platforms |
| LangChain/LangGraph | First-class MPL middleware for LangChain workflows |
| CrewAI/AutoGen | Plugin support for popular multi-agent frameworks |

### Protocol Extensions

| Item | Description |
|------|-------------|
| Protobuf payload support | First-class support for Protocol Buffer encoded payloads |
| Streaming envelopes | Support for long-running streaming agent interactions |
| Binary envelope format | Compact binary serialization for high-throughput scenarios |

### Registry Federation

| Item | Description |
|------|-------------|
| Multi-registry federation | Federate STypes across organizational boundaries |
| Registry mirroring | Replicate registry content for availability and locality |
| Conflict resolution | Automated handling of SType version conflicts across registries |

### Tooling

| Item | Description |
|------|-------------|
| Visual schema designer | GUI tool for designing and testing SType schemas |
| Envelope inspector | Developer tool for debugging envelope contents and flow |
| VS Code extension | IDE support for SType authoring and validation |

### Enterprise Features

| Item | Description |
|------|-------------|
| SSO/RBAC for registry | Enterprise identity and access management |
| Multi-tenancy | Isolated namespaces and resource quotas |
| Conformance certification | Formal certification program for MPL-compliant implementations |

---

## Contributing to the Roadmap

Have ideas for the roadmap? We welcome community input:

- **Feature requests**: [Open an issue](https://github.com/esploro-group/mpl/issues/new) with the `enhancement` label
- **Discuss priorities**: Join the conversation in [GitHub Discussions](https://github.com/esploro-group/mpl/discussions)
- **Contribute directly**: See the [Contributing Guide](contributing.md) to help implement roadmap items

!!! note "Roadmap Updates"

    This roadmap is updated as development progresses. Items may be reprioritized based on community feedback and adoption patterns. Check back regularly for the latest status.
