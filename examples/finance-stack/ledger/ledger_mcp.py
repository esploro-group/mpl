#!/usr/bin/env python3
"""A demo general ledger behind an MCP endpoint (JSON-RPC over HTTP, POST /mcp).

It does what an ERP's MCP server might: list accounts and post journal entries.
It has no policy of its own; that is the point of the demo. The accounts are
made up, and entries are kept in memory and lost when it stops. Standard library
only.
"""

import json
from decimal import Decimal, InvalidOperation
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ACCOUNTS = {
    "1030": "Demo Customer Funds",
    "1120": "Demo Operating Bank",
    "2010": "Demo Accounts Payable",
    "6100": "Demo Office Expenses",
}
JOURNAL = []

TOOLS = [
    {
        "name": "list_accounts",
        "description": "List the chart of accounts.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "post_journal_entry",
        "description": "Post a balanced journal entry.",
        "inputSchema": {
            "type": "object",
            "required": ["lines", "memo"],
            "properties": {
                "memo": {"type": "string"},
                "lines": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["account"],
                        "properties": {
                            "account": {"type": "string"},
                            "debit": {"type": "number"},
                            "credit": {"type": "number"},
                        },
                    },
                },
            },
        },
    },
    {
        "name": "delete_journal_entry",
        "description": "Delete a posted entry.",
        "inputSchema": {
            "type": "object",
            "required": ["entry_id"],
            "properties": {"entry_id": {"type": "string"}},
        },
    },
]


def post_journal_entry(lines, memo):
    for line in lines:
        if line["account"] not in ACCOUNTS:
            raise ValueError(f"unknown account {line['account']}")
    debit = sum(Decimal(str(line.get("debit", 0))) for line in lines)
    credit = sum(Decimal(str(line.get("credit", 0))) for line in lines)
    if debit != credit:
        raise ValueError(f"unbalanced: debits {debit}, credits {credit}")
    entry_id = f"DEMO-{len(JOURNAL) + 1:04d}"
    JOURNAL.append({"id": entry_id, "lines": lines, "memo": memo})
    return f"Posted {entry_id}: USD {debit:,.2f}, memo: {memo}"


def delete_journal_entry(entry_id):
    JOURNAL[:] = [entry for entry in JOURNAL if entry["id"] != entry_id]
    return f"Deleted {entry_id}"


HANDLERS = {
    "list_accounts": lambda: json.dumps(ACCOUNTS),
    "post_journal_entry": post_journal_entry,
    "delete_journal_entry": delete_journal_entry,
}


def call_tool(params):
    name = params.get("name")
    if name not in HANDLERS:
        return {"content": [{"type": "text", "text": f"unknown tool {name}"}], "isError": True}
    try:
        text, is_error = HANDLERS[name](**params.get("arguments", {})), False
    except (ValueError, TypeError, KeyError, InvalidOperation) as exc:
        text, is_error = f"rejected by the ledger: {exc}", True
    print(f"tools/call {name}: {text}", flush=True)
    return {"content": [{"type": "text", "text": text}], "isError": is_error}


def handle(message):
    method, params = message.get("method"), message.get("params") or {}
    if method == "initialize":
        return {
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "demo-ledger", "version": "0.1.0"},
        }
    if method == "tools/list":
        return {"tools": TOOLS}
    if method == "tools/call":
        return call_tool(params)
    return None


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self._send(200 if self.path == "/health" else 404, {"status": "ok"})

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        if "id" not in message:  # a notification gets no answer
            self._send(202, None)
            return
        result = handle(message)
        reply = {"jsonrpc": "2.0", "id": message["id"]}
        if result is None:
            reply["error"] = {"code": -32601, "message": f"unknown method {message.get('method')}"}
        else:
            reply["result"] = result
        self._send(200, reply)

    def _send(self, status, body):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_args):
        pass


if __name__ == "__main__":
    print("demo ledger listening on :8080", flush=True)
    ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
