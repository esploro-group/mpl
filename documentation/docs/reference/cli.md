---
title: CLI Reference
---

# CLI Reference

Command reference for the `mpl` binary. For the installed version, `mpl --help` and `mpl <command> --help` are authoritative.

## Installation

mpl is not published to package managers or as release binaries yet. Install the CLI from this repository with Cargo:

```bash
cargo install --git https://github.com/esploro-group/mpl mplx
```

The binary is called `mpl`.

## Global Options

| Option | Description |
|---|---|
| `-v, --verbose` | Enable verbose logging |
| `--data-dir <DATA_DIR>` | Data directory (default: `~/.mpl`) |
| `-h, --help` | Display help for the current command |
| `-V, --version` | Display the version of the top-level CLI |

## Commands

### `mpl proxy`

Start the proxy using an upstream server URL.

```bash
mpl proxy http://localhost:8080
```

| Argument / option | Default | Description |
|---|---|---|
| `<UPSTREAM>` | required | Upstream server URL |
| `-l, --listen <LISTEN>` | `0.0.0.0:9443` | Listen address |
| `-m, --mode <MODE>` | `development` | `development` (log violations) or `production` (enforce validation) |
| `--learn` | enabled | Enable schema learning |
| `--schemas <SCHEMAS>` | unset | Path to schemas directory |
| `--metrics-port <METRICS_PORT>` | `9100` | Metrics port; 0 disables it |
| `--ui` | enabled | Enable web UI |
| `--ui-port <UI_PORT>` | `9080` | Web UI port |
| `--proof-records <DIR>` | unset | Directory in which to write regulog proof records; off by default |

Alias: `mpl p`.

### `mpl schemas`

Manage schema inference and approval. Run `mpl schemas --help` to list the subcommands.

#### `mpl schemas generate`

Generate schemas from recorded traffic in the data directory.

| Option | Default |
|---|---|
| `--min-samples <MIN_SAMPLES>` | `10` |
| `-o, --output <OUTPUT>` | `./schemas` |

```bash
mpl schemas generate --min-samples 50 --output ./schemas
```

#### `mpl schemas list`

List schemas. Status values are `active`, `pending`, and `all`; omitting the filter includes all statuses.

| Option | Default |
|---|---|
| `--status <STATUS>` | unset |
| `-p, --path <PATH>` | `./schemas` |

```bash
mpl schemas list --status pending
```

#### `mpl schemas approve`

Approve a pending SType, or all pending schemas.

| Argument / option | Default |
|---|---|
| `[STYPE]` | optional |
| `--all` | unset |
| `-p, --path <PATH>` | `./schemas` |

```bash
mpl schemas approve org.example.Record.v1
mpl schemas approve --all
```

#### `mpl schemas show`

Display a schema and its details.

| Argument / option | Default |
|---|---|
| `<STYPE>` | required |
| `-p, --path <PATH>` | `./schemas` |

```bash
mpl schemas show org.example.Record.v1
```

#### `mpl schemas export`

Export schemas to a registry directory.

| Option | Default |
|---|---|
| `-o, --output <OUTPUT>` | `./registry` |
| `-p, --path <PATH>` | `./schemas` |
| `-m, --mode <MODE>` | `delta` |

Export modes: `new`, `delta`, `full`, and `bump`.

```bash
mpl schemas export --output ./registry --mode delta
```

### `mpl ui`

Launch the web dashboard.

| Option | Default |
|---|---|
| `-p, --port <PORT>` | `9080` |
| `--open` | enabled (open a browser automatically) |

```bash
mpl ui --port 9080
```

Alias: `mpl dashboard`.

### `mpl init`

Initialize a registry namespace and directory structure.

| Argument / option | Default |
|---|---|
| `<NAMESPACE>` | required |
| `-o, --output <OUTPUT>` | `.` |

```bash
mpl init org.example --output ./example-registry
```

### `mpl add-stype`

Add a semantic type from an existing JSON schema. Use a registry working directory where you intend to create these files.

| Argument / option | Description |
|---|---|
| `<STYPE>` | SType identifier |
| `<SCHEMA>` | Path to the JSON schema file |
| `--examples <EXAMPLES>` | Optional example file paths |

```bash
mpl add-stype org.example.Record.v1 schema.json --examples example.json
```

### `mpl add-tool`

Add a tool descriptor to the registry working directory.

| Argument / option | Description |
|---|---|
| `<TOOL_ID>` | Tool identifier |
| `--args-stype <ARGS_STYPE>` | Arguments SType |
| `--returns-stype <RETURNS_STYPE>` | Return SType |
| `--profile <PROFILE>` | Optional QoM profile |
| `--policy <POLICY>` | Optional policy reference |

```bash
mpl add-tool example.read.v1 --args-stype org.example.Query.v1 --returns-stype org.example.Record.v1
```

### `mpl add-profile`

Add a QoM profile from a JSON file to the registry working directory.

| Argument | Description |
|---|---|
| `<NAME>` | Profile name |
| `<PROFILE>` | Path to the profile JSON file |

```bash
mpl add-profile example-profile profile.json
```

### `mpl lint`

Lint a registry directory.

| Argument | Default |
|---|---|
| `[PATH]` | `.` |

```bash
mpl lint ./registry
```

### `mpl validate`

Validate a JSON payload against a semantic type. Pass JSON directly or use a plain file path (no prefix).

| Argument / option | Default |
|---|---|
| `<PAYLOAD>` | required |
| `--stype <STYPE>` | required |
| `--schema <SCHEMA>` | unset; schema is looked up in the registry |
| `-r, --registry <REGISTRY>` | `./registry` |

```bash
mpl validate payload.json --stype org.example.Record.v1 --schema schema.json
```

### `mpl hash`

Compute the semantic hash of a JSON payload. Pass a JSON string or plain file path.

| Argument | Description |
|---|---|
| `<PAYLOAD>` | JSON string or path to a JSON file |

```bash
mpl hash '{"name": "example", "count": 1}'
```

### `mpl qom`

Work with QoM profiles. Run `mpl qom --help` for the subcommands.

#### `mpl qom evaluate`

Evaluate a request using a QoM profile. The current implementation uses illustrative schema-fidelity and instruction-compliance metrics; it does not independently validate the input or response against a schema.

| Option | Default |
|---|---|
| `--profile <PROFILE>` | required; a name or path |
| `--payload <PAYLOAD>` | required; JSON or plain file path |
| `--response <RESPONSE>` | optional; accepted, but not evaluated in the current implementation |
| `-r, --registry <REGISTRY>` | `./registry` |

```bash
mpl qom evaluate --profile qom-basic --payload request.json
```

### `mpl verify-record`

Check a regulog proof record against its stored hash.

| Argument / option | Description |
|---|---|
| `<FILE>` | Proof-record JSON file |
| `--json` | Print the result as JSON |

```bash
mpl verify-record record.json --json
```

### `mpl conformance`

Run conformance tests on the registry.

| Option | Default |
|---|---|
| `-r, --registry <REGISTRY>` | `./registry` |
| `--filter <FILTER>` | unset (filter STypes by pattern) |

```bash
mpl conformance --registry ./registry --filter org.example
```

### `mpl help`

Print help for the top-level command or a subcommand.

```bash
mpl help schemas generate
```

## Exit Codes

The top-level CLI returns 0 on success, 1 for a command error, and 2 for a command-line parsing error. The record verifier additionally returns:

| Code | `mpl verify-record` result |
|---|---|
| 0 | Record matches its stored hash, or has no hash (cannot be checked for edits) |
| 1 | Record does not match its stored hash |
| 2 | Input cannot be read or is not a JSON object |

The CLI does not define distinct exit codes for configuration, connection, or missing-schema errors.

## Environment Variables

No MPL-specific environment variable overrides are declared for these CLI arguments. Use the documented command-line options to configure the CLI.
