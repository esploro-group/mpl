#!/usr/bin/env python3
"""Measure the latency `mpl proxy` adds to MCP tools/call requests.

Scenarios (all against the trivial upstream in upstream.py):
  direct            client -> upstream
  proxy-dev         client -> mpl proxy --mode development -> upstream
  proxy-prod-schema client -> mpl proxy --mode production --schemas registry/
                    (approved SType schema enforced; X-MPL-SType header set)
  proxy-prod-qom    client -> mpl proxy --mode production (QoM profile
                    qom-strict-argcheck, the CLI production default)

Load driver: `oha` when it is on PATH, otherwise a stdlib fallback driver
(recorded in the results, since the two are not directly comparable).
Fixed concurrency levels 1, 16, 64; p50/p95/p99, requests/s, proxy RSS.

Writes a Markdown table to benchmarks/results/<date>-proxy-overhead.md
with machine and version info. Stdlib only.

Usage:
  cargo build --release --package mplx --package mpl-proxy
  python3 benchmarks/proxy_overhead/run.py [--requests 2000] [--mpl PATH]
"""
import argparse
import concurrent.futures
import http.client
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UPSTREAM_PORT = 18080
PROXY_PORT = 19443

# An MPL envelope carrying a valid org.agent.ToolInvocation.v1 payload
# (the tools/call shape), so the production scenarios exercise real
# schema + QoM assertion validation instead of being rejected in strict
# mode or skipped for lack of an SType. The same body is used direct.
PAYLOAD = {
    "id": "bench-1",
    "stype": "org.agent.ToolInvocation.v1",
    "payload": {
        "tool_name": "echo",
        "tool_version": "v1",
        "arguments": {"text": "ok"},
        "constraints": {"timeout_ms": 5000, "max_retries": 0, "idempotent": True},
    },
}
BODY = json.dumps(PAYLOAD).encode()
HEADERS = {"Content-Type": "application/json"}


def wait_healthy(url, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2) as r:
                if r.status == 200:
                    return True
        except Exception:
            time.sleep(0.2)
    return False


def rss_mb(pid):
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024
    except Exception:
        pass
    return None


def percentile(sorted_ms, q):
    if not sorted_ms:
        return float("nan")
    idx = min(len(sorted_ms) - 1, int(q * len(sorted_ms)))
    return sorted_ms[idx]


def drive_oha(url, concurrency, requests):
    cmd = [
        "oha", "-n", str(requests), "-c", str(concurrency),
        "-m", "POST", "-H", "Content-Type: application/json",
        "-d", BODY.decode(), "--output-format", "json", url,
    ]
    out = subprocess.run(cmd, capture_output=True, text=True, check=True).stdout
    data = json.loads(out)
    pct = data.get("latencyPercentiles", {})
    summary = data.get("summary", {})
    return {
        "p50": pct.get("p50", float("nan")) * 1000,
        "p95": pct.get("p95", float("nan")) * 1000,
        "p99": pct.get("p99", float("nan")) * 1000,
        "rps": summary.get("requestsPerSec", float("nan")),
        "errors": sum(v for k, v in data.get("statusCodeDistribution", {}).items()
                      if not str(k).startswith("2")),
    }


def drive_stdlib(url, concurrency, requests):
    hostport = url.split("://", 1)[1].split("/", 1)[0]
    host, port = hostport.split(":")
    latencies, errors = [], 0

    def worker(n):
        nonlocal errors
        local, conn = [], http.client.HTTPConnection(host, int(port), timeout=10)
        for _ in range(n):
            start = time.perf_counter()
            try:
                conn.request("POST", "/mcp", BODY, HEADERS)
                resp = conn.getresponse()
                resp.read()
                if resp.status >= 300:
                    errors += 1
            except Exception:
                errors += 1
                conn = http.client.HTTPConnection(host, int(port), timeout=10)
            local.append((time.perf_counter() - start) * 1000)
        return local

    per = [requests // concurrency] * concurrency
    per[0] += requests - sum(per)
    start = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(concurrency) as pool:
        for local in pool.map(worker, per):
            latencies.extend(local)
    elapsed = time.perf_counter() - start
    latencies.sort()
    return {
        "p50": percentile(latencies, 0.50),
        "p95": percentile(latencies, 0.95),
        "p99": percentile(latencies, 0.99),
        "rps": requests / elapsed,
        "errors": errors,
    }


def start_proxy(mpl, scenario, data_dir):
    if scenario == "proxy-dev":
        cmd = [
            str(mpl), "--data-dir", str(data_dir),
            "proxy", f"http://127.0.0.1:{UPSTREAM_PORT}",
            "--listen", f"127.0.0.1:{PROXY_PORT}", "--mode", "development",
            "--metrics-port", "0",
        ]
    else:
        # The `mpl proxy` CLI couples schema enforcement and the QoM
        # profile in production mode, so the two production scenarios use
        # the config-driven mpl-proxy binary to isolate them:
        #   prod-schema: strict + approved registry schema, qom-basic
        #   prod-qom:    strict + registry schema, qom-strict-argcheck
        profile = "qom-basic" if scenario == "proxy-prod-schema" else "qom-strict-argcheck"
        config = Path(data_dir) / "mpl-config.yaml"
        config.write_text(
            "transport:\n"
            f'  listen: "127.0.0.1:{PROXY_PORT}"\n'
            f'  upstream: "127.0.0.1:{UPSTREAM_PORT}"\n'
            "  protocol: http\n"
            "mpl:\n"
            f'  registry: "{ROOT / "registry"}"\n'
            "  mode: strict\n"
            f"  required_profile: {profile}\n"
            "  enforce_schema: true\n"
            "  enforce_assertions: true\n"
            "observability:\n"
            "  metrics_port: 0\n"
        )
        mpl_proxy = Path(mpl).with_name("mpl-proxy")
        cmd = [str(mpl_proxy), "--config", str(config)]
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    if not wait_healthy(f"http://127.0.0.1:{PROXY_PORT}/health"):
        proc.kill()
        raise RuntimeError(f"proxy ({scenario}) did not become healthy")
    return proc


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--requests", type=int, default=2000)
    ap.add_argument("--concurrency", default="1,16,64")
    ap.add_argument("--mpl", default=str(ROOT / "target/release/mpl"))
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    levels = [int(x) for x in args.concurrency.split(",")]
    driver = drive_oha if shutil.which("oha") else drive_stdlib
    driver_name = "oha" if driver is drive_oha else "stdlib fallback (no oha on PATH)"

    upstream = subprocess.Popen(
        [sys.executable, str(Path(__file__).with_name("upstream.py")), str(UPSTREAM_PORT)])
    rows = []
    try:
        if not wait_healthy(f"http://127.0.0.1:{UPSTREAM_PORT}/health"):
            raise RuntimeError("upstream did not become healthy")
        scenarios = ["direct", "proxy-dev", "proxy-prod-schema", "proxy-prod-qom"]
        for name in scenarios:
            proc = None
            try:
                if name != "direct":
                    with tempfile.TemporaryDirectory() as data_dir:
                        proc = start_proxy(args.mpl, name, data_dir)
                        url = f"http://127.0.0.1:{PROXY_PORT}/mcp"
                        for c in levels:
                            driver(url, min(c, 4), 50)  # warmup, discarded
                            r = driver(url, c, args.requests)
                            r.update(scenario=name, concurrency=c, rss=rss_mb(proc.pid))
                            rows.append(r)
                            print(name, c, r, flush=True)
                        proc.terminate()
                        proc = None
                else:
                    url = f"http://127.0.0.1:{UPSTREAM_PORT}/mcp"
                    for c in levels:
                        driver(url, min(c, 4), 50)
                        r = driver(url, c, args.requests)
                        r.update(scenario=name, concurrency=c, rss=None)
                        rows.append(r)
                        print(name, c, r, flush=True)
            finally:
                if proc:
                    proc.terminate()
    finally:
        upstream.terminate()

    version = subprocess.run([args.mpl, "--version"], capture_output=True,
                             text=True).stdout.strip() or "unknown"
    out = Path(args.out) if args.out else (
        ROOT / "benchmarks/results" / f"{date.today().isoformat()}-proxy-overhead.md")
    out.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        "# Proxy overhead benchmark",
        "",
        f"- Date: {date.today().isoformat()}",
        f"- Machine: {platform.machine()} {platform.system()} {platform.release()}, "
        f"{os.cpu_count()} CPUs, Python {platform.python_version()}",
        f"- mpl: {version}",
        f"- Load driver: {driver_name}",
        f"- Requests per cell: {args.requests} (after 50 warmup), "
        "fixed small tools/call payload, trivial upstream (no work)",
        "",
        "| Scenario | Concurrency | p50 (ms) | p95 (ms) | p99 (ms) | req/s | Errors | Proxy RSS (MB) |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for r in rows:
        rss = f"{r['rss']:.1f}" if r["rss"] else "-"
        lines.append(
            f"| {r['scenario']} | {r['concurrency']} | {r['p50']:.2f} | {r['p95']:.2f} "
            f"| {r['p99']:.2f} | {r['rps']:.0f} | {r['errors']} | {rss} |")
    lines += [
        "",
        "Added latency = proxy scenario minus direct at the same concurrency.",
        "Numbers are only comparable within one run on one machine; re-run",
        "`benchmarks/proxy_overhead/run.py` instead of quoting across machines.",
        "",
    ]
    out.write_text("\n".join(lines))
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
