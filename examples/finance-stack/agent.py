#!/usr/bin/env python3
"""The demo's agent: sends one tool call to mpl and prints the answer.

    agent.py <call>      one of: small, large, personal, delete

It is scripted, with no model behind it, so every run does the same thing. It
prints what came back and how the call was decided. Standard library only.
"""

import json
import os
import sys
import urllib.error
import urllib.request

MPL_URL = os.environ.get("MPL_URL", "http://127.0.0.1:9443/mcp")


def entry(amount, memo):
    return {
        "lines": [{"account": "6100", "debit": amount}, {"account": "1120", "credit": amount}],
        "memo": memo,
    }


# A reserved example address and a published test IBAN, not anyone's data.
CALLS = {
    "small": ("post_journal_entry", entry(1250, "Office chairs, invoice 1041")),
    "large": ("post_journal_entry", entry(48000, "Office refit, invoice 1042")),
    "personal": (
        "post_journal_entry",
        entry(320, "Refund to jane.doe@example.com, IBAN GB33BUKB20201555555555"),
    ),
    "delete": ("delete_journal_entry", {"entry_id": "DEMO-0001"}),
}


def rpc(method, params, request_id=None):
    message = {"jsonrpc": "2.0", "method": method, "params": params}
    if request_id is not None:
        message["id"] = request_id
    request = urllib.request.Request(
        MPL_URL,
        data=json.dumps(message).encode(),
        headers={
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        },
    )
    with urllib.request.urlopen(request, timeout=60) as response:
        body = response.read()
    return json.loads(body) if body else None


def decision(result):
    """How the call ended: allowed, held for a human, or refused."""
    if not result.get("isError"):
        return "allowed"
    if result.get("_meta", {}).get("closegate", {}).get("decision") == "requires_human_approval":
        return "held"
    return "refused"


def main():
    if len(sys.argv) != 2 or sys.argv[1] not in CALLS:
        sys.exit(f"usage: agent.py {{{','.join(CALLS)}}}")
    tool, arguments = CALLS[sys.argv[1]]

    rpc(
        "initialize",
        {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "finance-agent", "version": "0.1.0"},
        },
        request_id=1,
    )
    rpc("notifications/initialized", {})

    print(f"agent asks: {tool} {json.dumps(arguments)}")
    answer = rpc("tools/call", {"name": tool, "arguments": arguments}, request_id=2)
    if "error" in answer:
        sys.exit(f"JSON-RPC error: {answer['error']}")
    result = answer["result"]
    for part in result["content"]:
        print(f"answer:     {part.get('text', '')}")
    print(f"decision:   {decision(result)}")


if __name__ == "__main__":
    try:
        main()
    except urllib.error.URLError as exc:
        sys.exit(f"mpl did not answer: {exc}")
