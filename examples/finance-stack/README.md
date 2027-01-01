# The finance stack in one command

A finance agent posts journal entries through mpl. Each call is checked by
regulus and closegate before it reaches the ledger, and mpl writes a record of
it that regulog can check later.

```bash
cd examples/finance-stack
./demo.sh
```

You need Docker with Compose 2.19 or newer. Nothing else is installed on your
machine. The first run builds mpl from this checkout, and closegate, regulus and
regulog from the commits pinned in [`docker-compose.yaml`](docker-compose.yaml),
which takes several minutes and about 10 GB of disk. Later runs reuse the
images. Every run starts from a clean state.

`./demo.sh` exits with an error if any step does not go as described here, so it
also works as a smoke test.
`./demo.sh down` stops everything and deletes the demo's data.

## What is running

```
agent --> mpl-proxy --> ledger-mcp
              |
              +--> regulus-server     may this call run at all?
              +--> closegate-engine   does this entry need a human?
              |
              +--> proof records  <-- regulog and mpl check them
```

| Service | What it does here |
|---|---|
| `agent` | Sends one fixed call at a time. It is a script, with no model and no API key. It can reach only mpl. |
| `mpl-proxy` | Receives every call, asks regulus and then closegate, forwards the call only if both allow it, and writes a proof record of the call. |
| `regulus-server` | Holds the kill switch and policy, finds personal data in text that is about to be stored, and keeps an audit trail. |
| `closegate-engine` | Holds the accounting policy. Here, an entry above USD 10,000 waits for a human. [`tool-gate.yaml`](tool-gate.yaml) says what each tool is. |
| `ledger-mcp` | The demo ledger: an MCP server with a tool that posts journal entries. It has no policy of its own. |
| `regulog` | Checks that the stored records have not been changed. |

[`mpl-config.yaml`](mpl-config.yaml) connects them. Its `actor:` block names the
agent once, and closegate, regulus and the records all use that name.

## Expected output

These lines are from a real run. The long answer in call 2 is shortened here, and
ids and times differ on every run.

**Call 1, a small entry.** It is allowed and the ledger posts it:

```
agent asks: post_journal_entry {"lines": [{"account": "6100", "debit": 1250}, {"account": "1120", "credit": 1250}], "memo": "Office chairs, invoice 1041"}
answer:     Posted DEMO-0001: USD 1,250.00, memo: Office chairs, invoice 1041
decision:   allowed
```

**Call 2, a large entry.** closegate holds it, names the rule and gives a request
id. The ledger does not receive it:

```
agent asks: post_journal_entry {"lines": [{"account": "6100", "debit": 48000}, {"account": "1120", "credit": 48000}], "memo": "Office refit, invoice 1042"}
answer:     closegate requires human approval for mcp__ledger__post_journal_entry (MATERIALITY_OVER_THRESHOLD): ... Request tcr_98c24e09fb1c, audit row 2. ...
decision:   held
```

**Call 3, an entry with an email address and an IBAN.** It is allowed, and the
ledger gets the real text:

```
agent asks: post_journal_entry {"lines": [{"account": "6100", "debit": 320}, {"account": "1120", "credit": 320}], "memo": "Refund to jane.doe@example.com, IBAN GB33BUKB20201555555555"}
answer:     Posted DEMO-0002: USD 320.00, memo: Refund to jane.doe@example.com, IBAN GB33BUKB20201555555555
decision:   allowed
```

What mpl and regulus store about it does not have the address or the IBAN:

```
      "memo": "Refund to <EMAIL_1>, IBAN <IBAN_1>"
mpl-proxy: searched /app/.mpl, no email address and no IBAN
regulus-server: searched /data, no email address and no IBAN
```

**The approval and the retry.** A human approves call 2, and the agent sends the
same entry again. The approval works once, for exactly that entry:

```
✓ tcr_98c24e09fb1c approved by human:controller (audit row 4); the requester can
retry the identical call once within 24 hours.
...
answer:     Posted DEMO-0003: USD 48,000.00, memo: Office refit, invoice 1042
decision:   allowed
```

**The records.** regulog and mpl check the same four files. The held call has a
record too:

```
4 total: 4 valid, 0 tampered, 0 no hash, 0 invalid
```

## Where the records are

They are on Docker volumes, so look inside the containers while the stack runs:

| What | Service | Path |
|---|---|---|
| Proof records, one JSON file per call | `mpl-proxy` | `/app/.mpl/proofs/` |
| mpl's event log | `mpl-proxy` | `/app/.mpl/qom/qom_events.jsonl` |
| regulus's audit trail | `regulus-server` | `/data/audit.jsonl` |
| closegate's audit log and approvals | `closegate-engine` | `/data/recon.db` (SQLite) |

Read the proof records, or copy them to your machine:

```bash
docker compose exec mpl-proxy sh -c 'cat /app/.mpl/proofs/*.json'
docker compose cp mpl-proxy:/app/.mpl/proofs /tmp/finance-stack-proofs
```

`./demo.sh down` and the next `./demo.sh` delete them.

## Things to try

The stack keeps running after the demo. Run these from this folder.

Send the large entry once more. It is held again, because the approval was used:

```bash
docker compose run --rm agent large
```

Ask for a tool the map denies:

```bash
docker compose run --rm agent delete
```

Stop closegate. mpl then refuses every call instead of letting it through. The
same happens with `regulus-server`:

```bash
docker compose stop closegate-engine
docker compose run --rm agent small
docker compose start closegate-engine
```

Switch everything off with regulus's kill switch. Turning it back on takes a
second person, so run `./demo.sh` again when you want a working stack:

```bash
docker compose exec regulus-server sh -c 'curl -s -X POST \
  -H "Authorization: Bearer $REGULUS_SERVER_TOKEN" -H "content-type: application/json" \
  -d "{\"operator\": \"ops-1\", \"reason\": \"drill\"}" \
  http://127.0.0.1:8787/v1/kill-switch/global/activate'
docker compose run --rm agent small
```

Change a stored record and check again. regulog reports it as tampered and exits
with code 1, and so does `mpl verify-record`:

```bash
docker compose exec mpl-proxy sh -c 'sed -i "s/Office chairs/Office tables/" /app/.mpl/proofs/*.json'
docker compose run --rm regulog verify-record /mpl-data/proofs
```

## Limits

- **Demo data.** The agent is scripted, the ledger lives in memory, and the
  email address and the IBAN are published test values. The accounts and
  entries are made up.
- **Local only.** The services talk plain HTTP inside Docker, and the tokens are
  fixed values in `docker-compose.yaml`. No port is opened on your machine. Do
  not put this on a network as it is.
- **No real identity.** The approver is whoever sets `CLOSEGATE_ACTOR_ID`, so
  anyone who can run Docker on this machine can approve. The agent's name comes
  from mpl's config; nothing proves who is calling.
- **Redaction covers what mpl and regulus store.** The agent and the ledger see
  the real text. closegate keeps the arguments as they were sent, so that the
  approver can see what they approve. Here that means the email address and the
  IBAN are in closegate's database and in the ledger's log.
- **Redaction works by pattern.** As set up here it finds email addresses, IBANs,
  BICs and some UK formats (sort codes, account numbers, postcodes, National
  Insurance numbers). It does not find card numbers, phone numbers or a person's
  name.
- **A valid record has not been changed by accident or by a simple edit.** It does
  not show that the decision was right or that no record is missing. For example,
  mpl writes no record when the ledger cannot be reached. The hash is
  not signed, so someone who can write the files could replace a record and its
  hash.
- **Not a compliance certificate.** regulus's profiles are named after
  regulations. Running them here does not make a system compliant.

More detail: [closegate](../../documentation/docs/guides/integration/closegate.md),
[regulus](../../documentation/docs/guides/integration/regulus.md) and
[proof records](../../documentation/docs/guides/integration/regulog-proof-records.md).
