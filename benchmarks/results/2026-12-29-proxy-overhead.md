# Proxy overhead benchmark

- Date: 2026-12-29
- Machine: x86_64 Linux 7.0.0-58-generic, 4 CPUs, Python 3.12.3
- mpl: mpl 0.1.2
- Load driver: stdlib fallback (no oha on PATH)
- Requests per cell: 2000 (after 50 warmup), fixed small tools/call payload, trivial upstream (no work)

| Scenario | Concurrency | p50 (ms) | p95 (ms) | p99 (ms) | req/s | Errors | Proxy RSS (MB) |
|---|---:|---:|---:|---:|---:|---:|---:|
| direct | 1 | 0.14 | 0.29 | 0.48 | 5842 | 0 | - |
| direct | 16 | 2.42 | 6.93 | 38.50 | 3944 | 0 | - |
| direct | 64 | 7.69 | 49.91 | 60.73 | 3239 | 0 | - |
| proxy-dev | 1 | 0.53 | 0.89 | 1.13 | 1862 | 0 | 21.5 |
| proxy-dev | 16 | 4.33 | 24.39 | 35.38 | 2468 | 0 | 24.0 |
| proxy-dev | 64 | 11.60 | 56.78 | 73.78 | 2413 | 0 | 25.9 |
| proxy-prod-schema | 1 | 1.00 | 1.52 | 1.90 | 915 | 0 | 19.4 |
| proxy-prod-schema | 16 | 5.83 | 67.57 | 70.67 | 1100 | 0 | 20.9 |
| proxy-prod-schema | 64 | 77.41 | 97.51 | 103.75 | 987 | 0 | 24.8 |
| proxy-prod-qom | 1 | 1.01 | 1.43 | 1.79 | 922 | 0 | 19.6 |
| proxy-prod-qom | 16 | 8.25 | 65.68 | 69.35 | 900 | 0 | 21.2 |
| proxy-prod-qom | 64 | 69.57 | 93.53 | 98.66 | 1052 | 0 | 24.7 |

Added latency = proxy scenario minus direct at the same concurrency.
Numbers are only comparable within one run on one machine; re-run
`benchmarks/proxy_overhead/run.py` instead of quoting across machines.
