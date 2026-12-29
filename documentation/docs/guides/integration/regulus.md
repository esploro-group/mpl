---
title: Redaction, kill switch and audit with regulus
description: Run every MCP tool call through the regulus control plane, so a kill switch and policy decide whether it runs and nothing the proxy stores holds personal data
---

# Redaction, kill switch and audit with regulus

[regulus](https://github.com/esploro-group/regulus) runs a local control plane, `regulus-server`, with a kill switch, identity-expiry check, policy engine, PII redaction and a hash-chained audit trail. With a `regulus:` section in the proxy config, the MPL proxy sends every MCP `tools/call` through it:

- the kill switch and policy decide whether the tool runs;
- the QoM event log, the dashboard and the learning samples only ever hold redacted text;
- each tool call lands on the regulus audit chain.

Without the section, the proxy behaves exactly as before.

## What happens to one tool call

```mermaid
sequenceDiagram
    participant A as Agent
    participant P as MPL proxy
    participant R as regulus-server
    participant T as MCP server
    A->>P: tools/call send_payment {to, iban, ...}
    P->>R: POST /v1/check phase=tool, target=send_payment, args
    R-->>P: allow / block / require_confirmation / halt
    alt not allowed
        P-->>A: isError result with message and clause
    else allow
        P->>T: tools/call (real arguments)
        T-->>P: result
        P->>R: POST /v1/check phase=model_output, texts=[argument and result strings]
        R-->>P: redacted texts
        P->>P: store redacted copies (QoM events, samples, record)
        P->>R: POST /v1/audit/events type=tool_execution
        P-->>A: result
    end
```

1. **Check.** `POST /v1/check` with phase `tool`, the tool name as `target` and the arguments as `args`, so policy rules can use `args.<name>`. regulus runs the kill switch, the identity-expiry check and the policy. A `tools/call` wrapped in an MPL envelope is found and checked the same way. When [closegate](closegate.md) is also configured, regulus decides first and closegate's gate only sees calls regulus allowed.
2. **Refusal.** Anything but `allow` goes back to the agent as an MCP tool result with `isError: true`. The text is regulus's `message` followed by the `clause`; `structuredContent` holds `decision`, `control`, `code`, `reason` and `clause`. The response also has the header `X-MPL-Regulus-Decision`. The tool does not run.
3. **Halt.** `halt` refuses the call and ends the MCP session (`Mcp-Session-Id`): every later request in that session gets `404`, as MCP does for a terminated session, without reaching regulus or the tool. The client has to start a new session, and its calls are checked again. Without a session id there is no session to end, so only the call itself is refused.
4. **Forward.** The MCP server always receives the real arguments.
5. **Redaction before anything is stored.** The string values of the arguments, of the result (or JSON-RPC error) and of any schema-validation errors go to regulus for redaction. The QoM event log, the learning samples and the interaction record only get the redacted copies. The tool name, `jsonrpc` and `id` stay as they are. Numbers and booleans are not sent.
6. **Audit.** `POST /v1/audit/events` with type `tool_execution`, operation `tool.call`, the tool name as `resource`, outcome `success` or `failure`, and in `details` the argument **names** (never the values) and `arguments_sha256`. When the interaction record is written, its `record_sha256` is added too, so the regulus chain and the MPL record point at each other.

`arguments_sha256` is the SHA-256 of the original arguments as regulog's canonical JSON (keys sorted, no spaces, non-ASCII written as UTF-8, floats as Python writes them), the same bytes as Python's `json.dumps(arguments, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`. The [proof record](regulog-proof-records.md) uses the same function, so its `inputs.arguments_sha256` always equals the audit event's. It lets anyone holding the original arguments prove what the call was, while the stored copies stay redacted.

The decisions also travel with the call: `GateOutcome.regulus` (on the response extensions and on the call's QoM event) holds the `tool` decision, control, code, clause, its audit reference, `arguments_sha256`, the redaction counts and the audit reference of the `tool_execution` event. It holds no argument or result text.

## Which redaction phase

The regulus control-plane API redacts `texts` in two phases only: `model` (which also runs policy and model-risk tiering for a model id) and `model_output` (PII redaction only). It has no phase for tool arguments and tool results. The proxy uses `model_output` without a `target`, because it is the only phase that does nothing but redaction. On the regulus audit chain these redactions therefore show up as `model_output` checks. A redaction-only phase for tool data is proposed in [esploro-group/regulus#411](https://github.com/esploro-group/regulus/issues/411); the proxy will switch to it once regulus has it.

## Fail closed

Every way the control plane can fail counts as a block:

| What goes wrong | Before the tool runs | After the tool ran |
|---|---|---|
| Server unreachable, timeout | refused, tool does not run | result withheld, `isError` result instead |
| Any status other than `200` (`400`, `401`, `500`, `503`, ...) | refused | result withheld |
| Body that is not a `CheckResponse` object, unknown `decision` | refused | result withheld |
| Redaction returns a different number of texts | | result withheld |
| Audit event not recorded | | result withheld |

A fail-closed refusal has `control: regulus-adapter` and `code: control_plane_unreachable`, as in the regulus Python adapter. When redaction fails, every string in the stored copies is replaced with `[REDACTED]`, so nothing unredacted is stored even then.

A config file that has a `regulus:` section but cannot be loaded (a typo, an unknown key) stops the proxy from starting, rather than starting with regulus off.

Batched JSON-RPC requests that contain a `tools/call` are refused with `400`; send each tool call on its own.

## Configuration

```yaml
transport:
  listen: "0.0.0.0:9443"
  upstream: "mcp-server:8080"
mpl:
  mode: transparent
observability: {}

regulus:
  url: http://127.0.0.1:8787        # default
  token_env: REGULUS_SERVER_TOKEN   # name of the variable holding the bearer token (default)
  timeout_ms: 5000                  # per request (default)
  context:                          # regulus CallContext, sent with every check and event
    app_name: payments-agent
    agent_name: payments
    tenant_id: acme
    purpose_code: PAYMENT
    region: uk
    subject_id: customer-42
    identity_expires_at: "2027-06-30T00:00:00Z"
    attributes:
      desk: treasury
```

| Key | Meaning |
|---|---|
| `url` | regulus-server base URL, `http://` or `https://`. |
| `token_env` | Environment variable that holds the bearer token. The token never goes in the file. When the variable is unset, no `Authorization` header is sent. |
| `timeout_ms` | Timeout for each request to regulus, in milliseconds. Must be positive. |
| `context` | The `CallContext`: `app_name`, `agent_name`, `tenant_id`, `user_id`, `session_id`, `invocation_id`, `purpose_code`, `subject_id`, `region`, `identity_expires_at` (ISO 8601) and `attributes` (string map). Unknown keys are an error. When `session_id` is not set, the MCP session id is sent. When `agent_name` is not set, the proxy's shared actor is sent as `agent_name` (the top-level `actor:` config, or `closegate.actor_id` / `actor_header_from` when set), so regulus, closegate and the proof record all name the same agent. An `identity_expires_at` that is not a valid date-time is sent as `1970-01-01T00:00:00Z`, so calls fail closed. |

## Try it

Start regulus-server (see the regulus docs), then the proxy with the config above:

```bash
export REGULUS_SERVER_TOKEN=...   # if the server has a token
mpl-proxy --config mpl-config.yaml
```

Activate the kill switch and every tool call through the proxy is refused with the kill-switch message and clause:

```bash
curl -X POST http://127.0.0.1:8787/v1/kill-switch/global/activate \
  -H "Authorization: Bearer $REGULUS_SERVER_TOKEN" \
  -H 'content-type: application/json' -d '{"operator": "ops-1", "reason": "drill"}'
```

## Limits

- Only `tools/call` is checked and redacted. Other MCP requests (`tools/list`, `resources/read`, ...) pass through as before.
- `require_confirmation` is returned to the agent as a refusal; the proxy has no way to ask a human and check again with `confirmation`.
- A result streamed as server-sent events is not parsed, so it is not stored at all; it is still returned to the agent.
- The result returned to the agent is the real one. Redaction applies to what the proxy stores.
