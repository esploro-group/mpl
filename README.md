<h1 align="center">mpl</h1>

<h3 align="center">Contracts, policy and proof for the AI agents your firm supervises.</h3>

<p align="center">
  When an AI agent calls a tool that can move money or change a record, someone will later ask what it did, whether it was allowed and how you know. mpl sits in the agent's traffic and answers those questions as it goes.
</p>

<p align="center">
  <a href="https://github.com/esploro-group/mpl/actions/workflows/ci.yaml"><img alt="CI" src="https://github.com/esploro-group/mpl/actions/workflows/ci.yaml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-14324f.svg"></a>
  <a href="https://docs.esploro.group/mpl/"><img alt="Docs" src="https://img.shields.io/badge/docs-docs.esploro.group%2Fmpl-14324f.svg"></a>
  <img alt="MCP and A2A" src="https://img.shields.io/badge/MCP%20%7C%20A2A-proxy-b79b52.svg">
  <img alt="Status: alpha" src="https://img.shields.io/badge/status-alpha-b79b52.svg">
</p>

<p align="center">
  <a href="https://mpl.esploro.group"><b>Website</b></a> •
  <a href="https://docs.esploro.group/mpl/">Documentation</a> •
  <a href="https://docs.esploro.group/mpl/getting-started/quick-start/">Quick Start</a> •
  <a href="https://github.com/esploro-group/mpl/discussions">Community</a> •
  <a href="https://www.esploro.group">Esploro</a>
</p>

## In plain terms

mpl is a proxy that sits between your agents (Claude, Copilot, ChatGPT, in-house agents) and the MCP or A2A servers they call. Your agents keep working as before. For every call, mpl:

1. **Checks it against a contract**: is this the kind of request this tool accepts, with the fields it needs?
2. **Applies your policy**: is this agent allowed to do this, and does a human need to sign off first?
3. **Measures the answer**: did the result meet the quality bar you set?
4. **Keeps a record anyone can check**: what was asked, what was decided, and a hash that shows the record has not been edited since.

You start by watching (nothing is blocked), learn the contracts from real traffic, then switch to enforcing when you are ready.

```
┌──────────────────────────────────────────────────────────────────┐
│  Your agents: Claude, Copilot, ChatGPT, in-house                  │
├──────────────────────────────────────────────────────────────────┤
│  mpl     contracts · quality · policy · records                  │
│    ├── regulus    kill switch, policy, PII redaction   (#34)     │
│    ├── closegate  segregation of duties, materiality,            │
│    │              human sign-off                        (#33)     │
│    └── regulog    proof records: regulog verify-record  (#32)    │
├──────────────────────────────────────────────────────────────────┤
│  MCP servers (ERP, ledger, payments, CRM) · A2A peers             │
└──────────────────────────────────────────────────────────────────┘
```

## Part of the esploro-group finance stack

mpl works on its own, and it is designed to be the runtime layer for the rest of the esploro-group tools:

| With | What it adds | Status |
|---|---|---|
| [closegate](https://github.com/esploro-group/closegate) | Before a tool call goes through, mpl asks closegate's tool-call gate: segregation of duties, materiality thresholds, accounts that always need a human, with the policy clause quoted back. | In progress, [#33](https://github.com/esploro-group/mpl/issues/33) |
| [regulus](https://github.com/esploro-group/regulus) | The regulus control plane supplies the kill switch, policy and model-risk checks, and PII redaction before anything is logged or stored. | In progress, [#34](https://github.com/esploro-group/mpl/issues/34) |
| [regulog](https://github.com/esploro-group/regulog) | Each interaction is written as a regulog proof record, so one verifier (`regulog verify-record`) covers agent decisions and agent traffic. | In progress, [#32](https://github.com/esploro-group/mpl/issues/32) |
| All of the above | A runnable example: an allowed call, a call held for sign-off, and a call with personal data, with the records verified at the end. | Planned, [#35](https://github.com/esploro-group/mpl/issues/35) |

Every integration is off unless you configure it, and each one fails closed: if closegate or regulus cannot be reached, the call does not go through.

**Honest limits.** mpl is alpha. It records and enforces what you configure; it does not decide what your policy should be, and it does not make a deployment compliant with any regime. The SDKs are not published to package registries yet; install from source.

---

## Get running in 2 minutes

```bash
cargo install --git https://github.com/esploro-group/mpl mplx
mpl proxy http://your-mcp-server:8080
```

Your agents keep working exactly as before: mpl observes, validates and records everything passing through. Open http://localhost:9080 for the dashboard.

When you're ready to enforce:

```bash
mpl schemas generate        # Learn contracts from live traffic
mpl schemas approve --all   # Lock them in
mpl proxy http://your-mcp-server:8080 --mode production
```

Now malformed requests are blocked before they reach your server.

---

## What this does for you

| Your problem | How mpl helps |
|-------------|---------------|
| Agent outputs are unpredictable | Contracts for every message type: invalid payloads are caught immediately |
| "It worked in testing" doesn't satisfy model risk or audit | Every interaction gets a tamper-evident hash and a quality score you can point to |
| Breaking changes surface in production | Schema validation catches structural errors at the protocol layer |
| No visibility into what agents actually did | Provenance on every call: which agent, what intent, which inputs, what quality score |
| An agent can reach tools that move money | Policy at the protocol layer, with closegate for sign-off rules ([#33](https://github.com/esploro-group/mpl/issues/33)) |

---

## This is not a guardrail

Guardrails are reactive safety nets: they block bad outputs after generation. mpl is different:

| | Guardrails | mpl |
|-|-----------|-----|
| **When** | After the agent responds | Before, during, and after |
| **What** | Filters harmful content | Defines what correct looks like, measures quality, records proof |
| **Scope** | Single agent output | The whole chain of calls across agents and tools |
| **Output** | Pass/block decision | Typed contracts, quality scores, provenance records, audit trails |
| **Adapts to** | Safety policies | Your schemas, your quality thresholds, your firm's policy |

mpl doesn't ask "is this safe?" It asks **"did this meet the contract, was it allowed, and can you prove it?"**

---

## Adapt It To Your Domain

### Define Your Own Contracts

Create a schema for any message type your agents handle:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "Payment Instruction",
  "type": "object",
  "required": ["debtor_account", "creditor_iban", "amount", "currency"],
  "properties": {
    "debtor_account": { "type": "string", "minLength": 1 },
    "creditor_iban": { "type": "string", "pattern": "^[A-Z]{2}[0-9]{2}[A-Z0-9]{11,30}$" },
    "amount": { "type": "string", "pattern": "^[0-9]+(\.[0-9]{1,2})?$" },
    "currency": { "type": "string", "pattern": "^[A-Z]{3}$" },
    "reference": { "type": "string", "maxLength": 140 }
  }
}
```

Save it as `registry/stypes/org/payments/Instruction/v1/schema.json` — done. Your agents now validate against it.

### Set Your Own Quality Thresholds

Pick which metrics matter for your use case:

```yaml
# qom-my-profile.json
name: "my-production-profile"
metrics:
  schema_fidelity: { min: 1.0 }          # Must match contract perfectly
  instruction_compliance: { min: 0.95 }   # Must follow constraints
  groundedness: { min: 0.90 }             # Claims must cite sources
```

### Write Your Own Policies

Enforce organizational rules at the protocol layer:

```yaml
policies:
  - name: "require-provenance"
    match: { stypes: ["org.finance.*"] }
    rules:
      - deny_if_missing: ["provenance.agent_id"]
      - require_profile: "my-production-profile"
```

### 25+ Contracts Ship Out of the Box

Get started without defining anything — use the pre-built types and extend from there:

| Namespace | Examples |
|-----------|----------|
| `org.*` | Calendar events, task plans, tool calls, workflows |
| `data.*` | Tables, records, queries, file metadata |
| `eval.*` | RAG queries, search results, feedback |
| `ai.*` | Prompt templates, completions, reasoning traces |

---

## SDK Examples

### Python

The SDKs are not on PyPI or npm yet ([#4](https://github.com/esploro-group/mpl/issues/4)); install them from this repository:

```bash
pip install ./python
```

```python
from mpl_sdk import Client, Mode

async with Client("http://localhost:9443", mode=Mode.PRODUCTION) as client:
    result = await client.call("calendar.create", {
        "title": "Quarterly Review",
        "start": "2025-03-15T14:00:00Z",
        "end": "2025-03-15T15:00:00Z"
    })

    result.valid       # True  — matched the contract
    result.qom_passed  # True  — met quality thresholds
    result.data        # The response payload
```

### TypeScript

```bash
cd typescript && npm ci && npm run build
```

```typescript
import { MplClient, Mode } from '@mpl/sdk';

const client = new MplClient('http://localhost:9443', { mode: Mode.Production });

const result = await client.call('calendar.create', {
  title: 'Quarterly Review',
  start: '2025-03-15T14:00:00Z',
  end: '2025-03-15T15:00:00Z',
});

result.valid;     // true  — matched the contract
result.qomPassed; // true  — met quality thresholds
```

### Docker

```bash
git clone https://github.com/esploro-group/mpl.git && cd mpl
docker compose up -d
curl http://localhost:9443/health  # {"status": "healthy"}
```

### Kubernetes

The chart runs the proxy as UID 1000 with `readOnlyRootFilesystem: true`, so the
image has to be one that meets it. Nothing is published to a registry by this
project: build the image and push it to wherever you pull images from.

```bash
docker build -t mpl-proxy .                          # multi-stage; runs as 1000
docker tag mpl-proxy registry.example.com/mpl-proxy:0.1.2
docker push registry.example.com/mpl-proxy:0.1.2
```

Then point the chart at that image, because its default `image.repository` is a
placeholder:

```bash
helm install mpl-proxy ./helm/mpl-proxy \
  --set image.repository=registry.example.com/mpl-proxy \
  --set image.tag=0.1.2 \
  --set transport.upstream=my-mcp-server:8080
```

QoM history is written under `/app/.mpl`, which the chart mounts as an
`emptyDir` so the write survives a read-only root filesystem.

**Upgrading from an image built before this change:** that image ran as root, so
a data volume it wrote is owned by root and the non-root process cannot write to
it. The [Kubernetes guide](https://docs.esploro.group/mpl/deployment/kubernetes/#upgrading-from-a-root-owned-data-volume)
has the one-off `chown` procedure; a fresh install needs nothing, because the
chart's data directory is an `emptyDir`.

---

## How It Works

**1. Contracts**

Every message declares what it is — a versioned identifier backed by a JSON Schema:

```json
{
  "stype": "org.calendar.Event.v1",
  "payload": { "title": "Meeting", "start": "2025-01-15T10:00:00Z", "end": "..." },
  "sem_hash": "blake3:7f2a...",
  "provenance": { "agent_id": "scheduler", "intent": "create-event" }
}
```

If the payload doesn't match the contract, it's rejected before reaching the server.

**2. Quality Measurement**

Six metrics you can mix and match into profiles:

| Metric | What it answers |
|--------|----------------|
| Schema Fidelity | Does the payload match the contract? |
| Instruction Compliance | Were the constraints followed? |
| Groundedness | Are claims backed by sources? |
| Determinism | Is the output stable across runs? |
| Ontology Adherence | Are domain rules respected? |
| Tool Outcome | Did the side effects match expectations? |

Use `qom-basic` while developing. Switch to `qom-strict-argcheck` for production. Or define your own.

**3. No Code Changes Required**

MPL runs as a proxy alongside your existing setup:

```
Agent  ──▶  MPL Proxy  ──▶  MCP/A2A Server
              │
              ├── Validates contracts
              ├── Measures quality
              ├── Applies policies
              └── Records everything
```

Start in transparent mode (observe only), graduate to strict (enforce) when you're ready.

**4. Evidence you can point to**

Every message through MPL carries a BLAKE3 hash (tamper detection), provenance metadata (who did what) and a quality report (did it meet thresholds). That is the raw material a supervisor or auditor asks for:

| What a reviewer asks | What MPL records |
|-------------|-------------------|
| Has this record been changed since it was written? | A hash over every payload; regulog-format records with `record_sha256` ([#32](https://github.com/esploro-group/mpl/issues/32)) |
| Which agent did this, for what purpose, on whose behalf? | Provenance on every message |
| Was the output checked before it was used? | Contract validation and quality scores, per call |
| Can you show the policy that applied? | The policy decision and, with closegate, the clause text ([#33](https://github.com/esploro-group/mpl/issues/33)) |

MPL produces evidence; it does not make a firm compliant with SS1/23, DORA, the EU AI Act or anything else. How the evidence maps to a regime is the firm's call.

---

## Documentation

Full docs at **[docs.esploro.group/mpl](https://docs.esploro.group/mpl/)**

| I want to... | Start here |
|--------------|-----------|
| Get running quickly | [Quick Start](https://docs.esploro.group/mpl/getting-started/quick-start/) |
| Understand the architecture | [How It Works](https://docs.esploro.group/mpl/overview/how-it-works/) |
| Follow a tutorial end-to-end | [Guides](https://docs.esploro.group/mpl/guides/) |
| Create my own contracts | [Custom SType Tutorial](https://docs.esploro.group/mpl/guides/tutorials/custom-stype/) |
| Look up SDK methods | [Python](https://docs.esploro.group/mpl/reference/python/) / [TypeScript](https://docs.esploro.group/mpl/reference/typescript/) |
| Deploy to Kubernetes | [Deployment](https://docs.esploro.group/mpl/deployment/) |
| Understand the evidence story | [Security & Compliance](https://docs.esploro.group/mpl/security/) |

---

## Status

| Phase | What's in it |
|-------|-------------|
| **Phase 1** — Complete | Core protocol, Python SDK, Sidecar Proxy, Schema Registry |
| **Phase 2** — Complete | TypeScript SDK, Registry API, Helm Chart, Policy Engine |
| **Phase 3** — In Progress | Conformance suite, A2A hardening, Production readiness |

---

## Repository

```
crates/mpl-protocol/    Core protocol (Rust)
crates/mpl-proxy/       Sidecar proxy
crates/mplx/            CLI tooling
python/                 Python SDK
typescript/             TypeScript SDK
registry/stypes/        Pre-built contract definitions
helm/mpl-proxy/         Kubernetes Helm chart
examples/               Tutorials and demos
documentation/          Documentation site (MkDocs → docs.esploro.group/mpl)
```

## Contributing and security

Issues and pull requests are welcome. Read [AGENTS.md](AGENTS.md) and the [Contributing Guide](https://docs.esploro.group/mpl/community/contributing/) first; pick a [good first issue](https://github.com/esploro-group/mpl/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22+no%3Aassignee) and comment to claim it.

Report security issues privately as described in [SECURITY.md](SECURITY.md), not in public issues. Anything else: [hello@esploro.group](mailto:hello@esploro.group).

Licensed under [MIT](LICENSE).

## Part of Esploro

mpl is maintained by [Esploro](https://www.esploro.group), which does evidence-first investment research and open-sources the tools it builds to do it.

| Project | What it does |
|---|---|
| [closegate](https://github.com/esploro-group/closegate) | The policy chokepoint for finance AI agents: segregation of duties, materiality rules, human sign-off and an append-only audit log. |
| [regulus](https://github.com/esploro-group/regulus) | The EU and UK compliance plane for agents: audit trail, retention, kill switch, model-risk tiering and framework-mapped evidence. |
| [regulog](https://github.com/esploro-group/regulog) | Compliance checks inside AI agents, with an audit trail and proof records you can re-run. |
| [lexcore](https://github.com/esploro-group/lexcore) | Financial regulation as Lean, so rules can be checked rather than just read. |

<!-- contributors:start -->
## Contributors

Thank you to everyone who has contributed:

<!-- avatars: <img src= entries go on this line --><a href="https://github.com/WTFitsmemyself" title="WTFitsmemyself"><img src="https://github.com/WTFitsmemyself.png?size=96" width="48" height="48" alt="WTFitsmemyself"></a><a href="https://github.com/praveenkumar010" title="praveenkumar010"><img src="https://github.com/praveenkumar010.png?size=96" width="48" height="48" alt="praveenkumar010"></a><a href="https://github.com/humoge7502" title="humoge7502"><img src="https://github.com/humoge7502.png?size=96" width="48" height="48" alt="humoge7502"></a><a href="https://github.com/CerealNose" title="CerealNose"><img src="https://github.com/CerealNose.png?size=96" width="48" height="48" alt="CerealNose"></a><a href="https://github.com/suirindo" title="suirindo"><img src="https://github.com/suirindo.png?size=96" width="48" height="48" alt="suirindo"></a><a href="https://github.com/DEMONCODEX" title="DEMONCODEX"><img src="https://github.com/DEMONCODEX.png?size=96" width="48" height="48" alt="DEMONCODEX"></a><a href="https://github.com/PiyushNile1509" title="PiyushNile1509"><img src="https://github.com/PiyushNile1509.png?size=96" width="48" height="48" alt="PiyushNile1509"></a>

Want to join them? Pick a [good first issue](https://github.com/esploro-group/mpl/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22+no%3Aassignee), comment to claim it, and read [AGENTS.md](AGENTS.md).
Your merged work also counts toward **[Esploro talent](https://github.com/esploro-group/talent)**, the hub where organisations find and hire people who have shipped esploro-group projects.
<!-- contributors:end -->
