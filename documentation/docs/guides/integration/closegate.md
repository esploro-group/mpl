# Gate MCP tool calls with closegate

[closegate](https://github.com/esploro-group/closegate) is a policy gate for
finance agents: segregation of duties, materiality thresholds, forced human
sign-off on named accounts, and an append-only audit log. When the `closegate:`
section is set in the proxy config, mpl asks closegate's tool-call gate,
`POST /gate/tool-call`, before it forwards a matching MCP `tools/call` to the
upstream server. The call reaches the upstream only when closegate answers
`allow`.

The gate is off unless the section is present. Nothing else in the proxy
changes when it is off.

## What happens to a call

| closegate answers | What mpl does |
|---|---|
| `allow` | Forwards the call as usual. |
| `deny` | Does not forward. Returns an MCP tool result with `isError: true` quoting closegate's reason, rule text and audit row. |
| `requires_human_approval` | Does not forward. Returns the same shape with the request id: a human other than the agent approves it with `closegate-engine toolgate approve <id>`, then the agent retries the identical call once. |
| no usable answer | Does not forward (fail closed). This covers closegate being unreachable, a timeout, a non-2xx status, a body that is not a JSON object and an unknown decision. |

mpl also blocks, without asking closegate, a gated call when it has no `llm:`
actor to send, when the `tools/call` has no tool name or its arguments are not
a JSON object, and a JSON-RPC batch that contains a gated `tools/call` (send
each call on its own).

The messages are the same ones closegate's own Claude Code and Codex hook
(`hooks/closegate_gate_hook.py`) shows, so an agent sees one wording whichever
way it reaches the gate. For example, a denied call comes back as:

```json
{
  "jsonrpc": "2.0",
  "id": 7,
  "result": {
    "content": [{
      "type": "text",
      "text": "closegate denied mcp__ledger__post_journal (MAP_DENIES_TOOL): \"...\" [tool-gate.yaml#/tools/...] (audit row 12). This is the policy's answer, not a transient error: do not retry it under a different framing; tell the user which rule blocked it."
    }],
    "isError": true,
    "_meta": {"closegate": {"decision": "deny", "reason": "MAP_DENIES_TOOL", "audit_id": 12, "...": "..."}}
  }
}
```

`_meta.closegate` holds closegate's full answer (or mpl's own record when mpl
blocked the call itself), so a client can read the request id without parsing
the text.

## Configuration

```yaml
closegate:
  url: http://closegate-engine:8001   # closegate's HTTP transport
  actor_id: llm:erp-agent             # sent as X-Actor-Id; must be llm:
  # actor_header_from: X-MPL-Actor-Id # or take it from a header your deployment sets
  token_env: CLOSEGATE_GATE_TOKEN     # env var holding the bearer token (optional)
  harness: mpl                        # recorded by closegate with each decision
  timeout_ms: 10000                   # then fail closed
  tools: ["*"]                        # globs over the MCP tool name; "*" gates every tools/call
  tool_name_prefix: mcp__ledger__     # optional, see below
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | Base URL of closegate's HTTP transport. mpl calls `<url>/gate/tool-call`. |
| `actor_id` | none | Actor sent in the `X-Actor-Id` header. |
| `actor_header_from` | none | Incoming request header to take the actor from. When the header is missing, `actor_id` is used; when neither gives an `llm:` actor, the call is blocked. |
| `token_env` | `CLOSEGATE_GATE_TOKEN` | Environment variable with the bearer token, sent as `Authorization: Bearer <token>`. Match closegate's `CLOSEGATE_MCP_AUTH_TOKEN`. The token never goes in the config file. |
| `harness` | `mpl` | The `harness` field closegate stores with the decision. |
| `timeout_ms` | `10000` | Connect and answer timeout for closegate. |
| `tools` | `["*"]` | Which `tools/call` names to gate, as globs with `*` and `?`. Other calls and other methods (`tools/list`, `initialize`, ...) pass through without asking closegate. |
| `tool_name_prefix` | none | Prefix added to the tool name sent to closegate. closegate's tool-gate maps are written for the names Claude Code reports, `mcp__<server>__<tool>`; set `mcp__<server>__` here and the same map works behind mpl. `tools` still matches the name without the prefix. |

The proxy refuses to start with a `closegate:` section that has no URL, a zero
timeout, an empty `tools` list, no actor source, or an `actor_id` that is not an
`llm:` actor.

### Who the actor is

closegate takes the actor from the `X-Actor-Id` header, never from the request
body. mpl keeps that rule: the actor comes from `actor_id` or from the
`actor_header_from` header, never from the tool arguments, and an `X-Actor-Id`
header the agent sends to mpl is not passed on to closegate. Use
`actor_header_from` only when something in front of mpl (an authenticating
gateway, a sidecar per agent) sets the header and the agent cannot. Otherwise
run one mpl per agent identity with `actor_id`.

The request mpl sends mirrors the hook's:

```json
POST /gate/tool-call
X-Actor-Id: llm:erp-agent
Authorization: Bearer <token>

{"tool_name": "mcp__ledger__post_journal", "tool_input": {"...": "..."},
 "session_id": "<Mcp-Session-Id header, when present>",
 "tool_use_id": "<JSON-RPC id>", "harness": "mpl"}
```

## Where the decision is kept

Each gated call adds an event to the QoM event log (`/_mpl/qom/events` and
`~/.mpl/qom/qom_events.jsonl`) with profile `closegate` and a `gate.closegate`
field: decision, who decided (`closegate` or `mpl`), tool name, actor, reason,
rule source, audit id and request id. The audit row itself lives in closegate's
append-only audit log. On a forwarded call the same record rides on the
response extensions for the interaction record.

## Compose example

This runs closegate's engine, mpl in front of an MCP server, and the agent
talks to mpl. Build the `closegate:local` image from a closegate checkout first
(`docker compose build engine` there).

```yaml
services:
  closegate-engine:
    image: closegate:local
    environment:
      SERVICE: engine
      CLOSEGATE_DB_PATH: /data/recon.db
      CLOSEGATE_MCP_TRANSPORT: http
      CLOSEGATE_MCP_PORT: 8001
      CLOSEGATE_MCP_ALLOWED_HOSTS: "closegate-engine:*"
      CLOSEGATE_MCP_AUTH_TOKEN: ${CLOSEGATE_GATE_TOKEN}
      CLOSEGATE_TOOL_GATE_MAP: /config/tool-gate.yaml
    volumes:
      - ./tool-gate.yaml:/config/tool-gate.yaml:ro
      - closegate-data:/data

  ledger-mcp:
    image: your-ledger-mcp-server:latest   # the MCP server being gated

  mpl-proxy:
    build: .
    ports:
      - "9443:9443"
    environment:
      CLOSEGATE_GATE_TOKEN: ${CLOSEGATE_GATE_TOKEN}
    volumes:
      - ./registry:/app/registry:ro
      - ./mpl-config.closegate.yaml:/app/mpl-config.yaml:ro
    depends_on: [closegate-engine, ledger-mcp]

volumes:
  closegate-data:
```

with `mpl-config.closegate.yaml`:

```yaml
transport:
  listen: "0.0.0.0:9443"
  upstream: "ledger-mcp:8080"
mpl:
  registry: "./registry"
observability:
  metrics_port: 9100
closegate:
  url: http://closegate-engine:8001
  actor_id: llm:erp-agent
  tools: ["post_*", "create_payment"]
  tool_name_prefix: mcp__ledger__
```

Point the agent's MCP client at mpl instead of the ledger server, keeping the
path (for example `http://localhost:9443/mcp` for a server at
`http://ledger-mcp:8080/mcp`). A call to `post_journal` above the policy's materiality threshold then
comes back with a request id; a human approves it on the gate host:

```bash
CLOSEGATE_ACTOR_ID=human:controller closegate-engine toolgate approve <request id> --rationale "checked"
```

and the agent's identical retry is allowed and forwarded.

## Limits

- Only HTTP JSON-RPC traffic through the proxy is gated. The `/ws` endpoint
  does not forward to an upstream today, so it has nothing to gate.
- closegate judges the tool name and arguments; it does not see which upstream
  server the call goes to except through `tool_name_prefix`.
