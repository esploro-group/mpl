---
title: regulog Proof Records
description: Keep a tamper-evident record of every tool call in regulog's proof-record format, and check it with mpl verify-record or regulog verify-record
---

# regulog Proof Records

The MPL proxy can write one **proof record** per MCP tool call. A proof record is a
small JSON file in [regulog](https://github.com/esploro-group/regulog)'s format. It
says what was called, what MPL decided, and which contracts were in force, and it
carries a hash of its own content. If anyone edits the file afterwards, the hash no
longer matches.

Finance teams that already keep agent decisions as regulog records can then check
the traffic records with the same tool:

```bash
mpl verify-record proofs/MPL-20261229-120000-1a2b3c4d.json
regulog verify-record proofs/MPL-20261229-120000-1a2b3c4d.json   # same answer
```

This is off by default. MPL's own BLAKE3 semantic hash is unchanged; the proof
record is an extra file format, not a replacement.

## Turn it on

Pick a directory and give it to the proxy in any of these ways:

=== "Config file"

    ```yaml
    mpl:
      proof_records_dir: ./proofs
    ```

=== "Environment"

    ```bash
    MPL_PROOF_RECORDS_DIR=./proofs mpl-proxy
    ```

=== "mpl proxy"

    ```bash
    mpl proxy http://mcp-server:8080 --proof-records ./proofs
    ```

Each `tools/call` request then produces `./proofs/<proof_id>.json`. Other JSON-RPC
methods (`tools/list`, `initialize`, ...) do not produce records.

!!! warning "Fails closed"
    When a directory is set, records are treated as required. If the directory
    cannot be created, the proxy does not start. If a record cannot be written, the
    client gets HTTP 500 with error `E-PROOF-RECORD` instead of the tool result.

## What a record holds

```json
{
  "proof_id": "MPL-20261229-120000-1a2b3c4d",
  "regulog_version": "0.3.0",
  "evaluated_at": "2026-12-29T12:00:00.123456+00:00",
  "inputs": {
    "kind": "mpl.interaction",
    "protocol": "mcp",
    "method": "tools/call",
    "tool": "place_order",
    "server": "broker-mcp:8080",
    "actor": "llm:desk-1",
    "request_id": 7,
    "arguments_sha256": "123e9b8e…",
    "arguments_semantic_hash": "b3:f5718e34…",
    "redacted_arguments": null,
    "mpl_version": "0.1.0"
  },
  "verdict": {
    "contract": {"checked": true, "stype": "org.finance.Order.v1", "valid": true,
                 "schema_valid": true, "qom_passed": true, "profile": "qom-basic", "errors": []},
    "qom_scores_bp": {"sf": 10000, "ic": 9512},
    "forwarded": true,
    "upstream_status": 200,
    "response_sha256": "9c1f…",
    "closegate": {"decision": "allow", "decided_by": "closegate", "reason": "READ_ONLY_TOOL",
                  "rule_source": "map#/tools/read_*", "audit_id": 11, "request_id": null,
                  "tool_name": "place_order"},
    "regulus": {"decision": "allow", "arguments_sha256": "123e9b8e…",
                "check_audit": {"…": "…"}, "redactions": {"EMAIL_ADDRESS": 1}}
  },
  "rule_pack_digests": {"mpl.contracts": "4be0…"},
  "record_sha256": "3573512f…"
}
```

- **Arguments are not stored**, only their hashes. `arguments_sha256` is the
  SHA-256 of the arguments' canonical JSON (the same rule as the record hash, below),
  so anyone holding the original arguments can recompute it.
  `arguments_semantic_hash` is MPL's BLAKE3 semantic hash of the same arguments.
- **`actor`** comes from the proxy's single actor source, the same one the
  closegate gate sends as `X-Actor-Id`: the top-level `actor:` config (`id`, or
  a `header_from` header your deployment sets), or `closegate.actor_id` /
  `closegate.actor_header_from` when those are set. It is never taken from the
  tool arguments, so the record and the gate always name the same actor. It is
  null when no actor source is configured.
- **`contract`** is MPL's schema and QoM result. `checked` is false when the call
  carried no SType, so nothing was validated.
- **QoM scores are integer basis points** (`0.9512` is written as `9512`), so no
  float enters the record from MPL itself. See [Floats](#floats).
- **`forwarded`** is false when strict mode or the closegate gate blocked the
  call; `upstream_status` and `response_sha256` are then null.
- **`closegate`** is the [closegate gate](closegate.md)'s decision for a gated
  call: `decision` (`allow`, `deny`, `requires_human_approval`), `decided_by`
  (`closegate`, or `mpl` when mpl blocked the call itself, for example because the
  gate was unreachable), `reason`, `rule_source`, `audit_id` (the row in
  closegate's audit log), `request_id` (for approvals) and `tool_name`. Calls the
  gate blocks get a record too, with `forwarded: false`. It is null when the call
  was not gated.
- **`regulus`** is the [regulus](regulus.md) decision when regulus is
  configured: the `tool` check's `decision`, control, code, clause and audit
  reference, `arguments_sha256` and the redaction counts. Calls regulus refuses
  get a record too, with `forwarded: false`.
- **`redacted_arguments`** is the regulus-redacted copy of the arguments, when
  regulus redacted the call. Raw arguments are never written; with regulus on,
  validation errors in `contract.errors` are the redacted copies too (or masked
  when the call was refused before redaction, where `redacted_arguments` is
  null).
- **Both chains point at each other.** With regulus on, the record's
  `record_sha256` is added to the regulus `tool_execution` audit event, and
  both carry the same `arguments_sha256` (one shared implementation).
- **`rule_pack_digests["mpl.contracts"]`** is a digest of the contract set in force:
  the SHA-256 of the canonical JSON of every file under `registry/stypes` (by path),
  plus the mode, required profile and enforcement switches.

## How the hash works

regulog's rule, which MPL follows exactly:

- **Canonical JSON** is Python's
  `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`:
  keys sorted by code point, no whitespace, non-ASCII written as UTF-8, `"` and `\`
  escaped, `\n \r \t \b \f` as short escapes and other control characters as
  `\u00XX`.
- **`record_sha256`** is the SHA-256 (hex) of the UTF-8 canonical JSON of the record
  without its `record_sha256` field.

Whitespace and key order in the file do not matter: the hash is over the values.

## Checking a record

```bash
mpl verify-record proofs/MPL-….json          # human-readable
mpl verify-record --json proofs/MPL-….json   # machine-readable
```

| Status | Meaning | Exit code |
|---|---|---|
| `valid` | The record matches its `record_sha256` | 0 |
| `tampered` | The record changed after it was written, or its hash field is malformed | 1 |
| `no_hash` | No `record_sha256` (written before regulog added one); it cannot be checked for edits | 0 |
| (error) | The file cannot be read or is not a JSON object | 2 |

These are the same outcomes and exit codes as `regulog verify-record`, and
`mpl verify-record` accepts records written by regulog too. A valid record shows the
file has not been edited since it was written. It does not show that the decision
in it was right.

## Floats

Python's `repr` and most JSON libraries write some floats differently (`1e-07` in
Python, `1e-7` elsewhere), which would change the hash. MPL handles this twice over:

1. Records MPL writes keep floats out of the values it controls (QoM scores are
   basis points).
2. Values MPL does not control (tool arguments inside a regulog record, request ids,
   records written by regulog) are written exactly as Python writes them. The test
   suite checks this against a corpus of 2,500 doubles formatted by Python.

## Compatibility tests

`crates/mpl-protocol/tests/fixtures/regulog/` holds records written by regulog's own
`write_proof`, with the script that made them (`generate.py`, standard library
only). They cover non-ASCII text, nested objects, empty arrays, escapes, large
integers, floats, `NaN`/`Infinity`, a tampered record and a record with no hash.
The Rust verifier must reproduce Python's canonical JSON for each one byte for byte.
In the other direction, `rust-written/` holds records written by MPL, and the
`regulog Proof Record Compatibility` CI job checks them, and freshly written ones,
with regulog's Python `verify_record`.

To regenerate after a regulog change:

```bash
python3 -I -B crates/mpl-protocol/tests/fixtures/regulog/generate.py \
  --regulog-src ../regulog/packages/regulog-core/src
MPL_REGEN_FIXTURES=1 cargo test -p mpl-protocol --test regulog_compat
```
