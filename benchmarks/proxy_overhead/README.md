# Proxy overhead benchmark

Answers "what does `mpl proxy` cost per MCP tool call?" with a reproducible
harness instead of a guess.

## What it measures

A trivial HTTP MCP upstream (`upstream.py`, fixed small response, no work)
is driven with `tools/call` requests at fixed concurrency levels 1, 16, 64
in four scenarios:

| Scenario | Path |
|---|---|
| `direct` | client -> upstream |
| `proxy-dev` | client -> `mpl proxy --mode development` -> upstream |
| `proxy-prod-schema` | client -> proxy strict mode, approved `registry/` schema, `qom-basic` -> upstream |
| `proxy-prod-qom` | client -> proxy strict mode, `registry/` schema, QoM profile `qom-strict-argcheck` -> upstream |

The `mpl proxy` CLI couples schema enforcement and the QoM profile in
production mode, so the two production scenarios run the config-driven
`mpl-proxy` binary with a generated config to isolate schema-only from
schema+QoM cost.

The request body is an MPL envelope carrying a valid
`org.agent.ToolInvocation.v1` payload (the tools/call shape), so the
production scenarios run real schema and QoM assertion validation rather
than skipping it or being rejected in strict mode. The same body is used
for the direct scenario.

Per scenario and concurrency level it reports p50/p95/p99 latency,
requests/s, error count, and proxy RSS, and writes a Markdown table with
machine and version info to `benchmarks/results/`.

Load driver: [`oha`](https://github.com/hatoo/oha) when it is on PATH,
otherwise a stdlib fallback driver. The driver used is recorded in the
results file; numbers from the two drivers are not directly comparable.

## Run it

```sh
cargo build --release --package mplx --package mpl-proxy
python3 benchmarks/proxy_overhead/run.py            # 2000 requests per cell
python3 benchmarks/proxy_overhead/run.py --requests 5000 --concurrency 1,16,64
```

No numbers go into the top-level README until produced by this script on a
named machine; quote the results file (machine, version, driver) with any
number you publish.
