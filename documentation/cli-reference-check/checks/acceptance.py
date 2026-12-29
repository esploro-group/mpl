"""Check CLI reference against the built MPL binary, without starting services."""
from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
DEFAULT_DOC = Path(os.environ.get("MPL_DOC_PATH", str(ROOT / "documentation/docs/reference/cli.md")))
DEFAULT_BINARY = ROOT / "target/debug" / ("mpl.exe" if os.name == "nt" else "mpl")
HEADING = re.compile(r"^#{3,4} `mpl ([^`]+)`\s*$", re.M)
FLAG = re.compile(r"(?<![\w-])--[a-z][a-z0-9-]*")
LONG_HELP = re.compile(r"^\s+(?:-[A-Za-z],\s*)?(--[a-z][a-z0-9-]*)(?:[\s,]|$)", re.M)
GLOBAL = {"--help", "--verbose", "--data-dir"}
SHORT_HELP = re.compile(r"^\s+(-[A-Za-z])(?:,|\s)", re.M)
SHORT_DOC = re.compile(r"(?<![\w-])-[A-Za-z](?![\w-])")
GLOBAL_SHORT = {"-v", "-h"}
ARG_HELP = re.compile(r"^\s+([<\[][A-Z][A-Z_0-9]*[>\]])(?:\s|$)", re.M)
def digest(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()

def collect_help(binary: Path, path: tuple[str, ...]) -> str:
    proc = subprocess.run([str(binary), *path, "--help"], capture_output=True,
                          text=True, encoding="utf-8", errors="replace", timeout=20)
    if proc.returncode != 0:
        raise RuntimeError(f"help failed for {' '.join(path) or 'mpl'}: exit {proc.returncode}")
    return proc.stdout

def children(help_text: str) -> list[str]:
    section = re.search(r"(?m)^Commands:\s*\n((?:[ \t]+[^\n]*\n?)*)", help_text)
    if not section:
        return []
    return [m.group(1) for m in re.finditer(r"(?m)^\s{2,}([a-z][a-z0-9-]*)\s{2,}\S", section.group(1))]

def documented_sections(doc: str) -> dict[str, str]:
    headers = list(HEADING.finditer(doc))
    return {m.group(1): doc[m.end():headers[i+1].start() if i+1 < len(headers)
            else len(doc)] for i, m in enumerate(headers)}

def check_values(help_text: str, section: str, command: str) -> list[dict]:
    errors = []
    matches = list(LONG_HELP.finditer(help_text))
    for index, match in enumerate(matches):
        flag = match.group(1)
        if command and flag in GLOBAL:
            continue
        block = help_text[match.end():matches[index+1].start() if index+1 < len(matches) else len(help_text)]
        defaults = re.findall(r"\[default: ([^\]\n]+)\]", block)
        for value in defaults:
            # Match the table row for this option rather than any unrelated default.
            lines = [line for line in section.splitlines() if flag in line and line.lstrip().startswith("|")]
            if not any(f"`{value}`" in line for line in lines):
                errors.append({"command": command or "mpl", "flag": flag, "missing_default": value})
        if "Possible values:" in block:
            values = re.findall(r"(?m)^\s*-\s+([a-z][a-z0-9-]*):", block)
            for value in values:
                if f"`{value}`" not in section:
                    errors.append({"command":command or "mpl", "flag":flag, "missing_enum":value})
    return errors

def verify(binary: Path, doc_path: Path) -> dict:
    doc = doc_path.read_text(encoding="utf-8")
    sections = documented_sections(doc)
    help_pages: dict[str, str] = {}
    def visit(path: tuple[str, ...] = ()):
        name = " ".join(path)
        help_pages[name] = collect_help(binary, path)
        for child in children(help_pages[name]):
            # Built-in help can itself list every command; do not recurse into it.
            if child == "help":
                if not path:
                    help_pages["help"] = ""
                continue
            visit((*path, child))
    visit()
    errors = []
    actual_commands = set(help_pages) - {""}
    if set(sections) != actual_commands:
        errors.append({"command_sections_missing": sorted(actual_commands-set(sections)),
                       "command_sections_unknown": sorted(set(sections)-actual_commands)})
    root_match = re.search(r"(?ms)^## Global Options\s*\n(.*?)(?=^## |\Z)", doc)
    root_section = root_match.group(1) if root_match else ""
    root_help_flags = set(LONG_HELP.findall(help_pages[""]))
    root_doc_flags = set(FLAG.findall(root_section))
    if root_help_flags != root_doc_flags:
        errors.append({"root_options_missing": sorted(root_help_flags-root_doc_flags),
                       "root_options_unknown": sorted(root_doc_flags-root_help_flags)})
    root_help_short = set(SHORT_HELP.findall(help_pages[""]))
    root_doc_short = set(SHORT_DOC.findall(root_section))
    if root_help_short != root_doc_short:
        errors.append({"root_short_missing": sorted(root_help_short-root_doc_short), "root_short_unknown": sorted(root_doc_short-root_help_short)})
    errors.extend(check_values(help_pages[""], root_section, ""))
    checks = []
    for command in sorted(actual_commands - {"help"}):
        actual = set(LONG_HELP.findall(help_pages[command])) - GLOBAL
        section = sections.get(command, "")
        # Final section after help contains other prose; command sections end at
        # their next heading, and the help pseudo-command is not a flag table.
        described = set(FLAG.findall(section)) - GLOBAL
        if actual != described:
            errors.append({"command": command, "missing": sorted(actual-described),
                           "unknown": sorted(described-actual)})
        actual_short = set(SHORT_HELP.findall(help_pages[command])) - GLOBAL_SHORT
        documented_short = set(SHORT_DOC.findall(section)) - GLOBAL_SHORT
        if actual_short != documented_short:
            errors.append({"command":command,"short_missing":sorted(actual_short-documented_short),"short_unknown":sorted(documented_short-actual_short)})
        args_section = re.search(r"(?m)^Arguments:\s*\n((?:[ \t]+[^\n]*\n?)*)", help_pages[command])
        positional = ARG_HELP.findall(args_section.group(1)) if args_section else []
        for argument in positional:
            if f"`{argument}`" not in section:
                errors.append({"command":command,"missing_positional":argument})
        if not re.search(r"(?m)^mpl " + re.escape(command) + r"(?:\s|$)", section):
            # Parent groups use an inline help example.
            if f"`mpl {command} --help`" not in section:
                errors.append({"command": command, "missing_example": True})
        errors.extend(check_values(help_pages[command], section, command))
        checks.append({"command": command, "actual_options": sorted(actual), "documented_options": sorted(described), "actual_short": sorted(actual_short), "documented_short":sorted(documented_short), "positionals":positional})
    return {"binary_sha256": digest(binary), "document_sha256": digest(doc_path),
            "actual_commands": sorted(actual_commands), "documented_commands": sorted(sections),
            "checked_command_count": len(checks), "checks": checks, "errors": errors,
            "passed": not errors,
            "help_sha256": {name: hashlib.sha256(page.encode()).hexdigest() for name, page in help_pages.items()}}
def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path(os.environ.get("MPL_DOC_BINARY", str(DEFAULT_BINARY))))
    parser.add_argument("--doc", type=Path, default=DEFAULT_DOC)
    args = parser.parse_args()
    try:
        result = verify(args.binary.resolve(), args.doc.resolve())
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        print(json.dumps({"passed": False, "error": str(exc)}))
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["passed"] else 1

if __name__ == "__main__":
    sys.exit(main())
