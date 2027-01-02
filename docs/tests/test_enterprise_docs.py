"""Regression checks for the evidence and status claims in the enterprise guides."""

import re
from pathlib import Path

import pytest


DOCS = Path(__file__).resolve().parents[1]
SECURITY = DOCS / "security.md"
MAPPING = DOCS / "regulated-enterprise-value.md"
ISSUE = re.compile(r"https://github\.com/esploro-group/mpl/issues/\d+\b")


@pytest.mark.parametrize("guide", [SECURITY, MAPPING], ids=lambda path: path.name)
def test_evidence_links_resolve(guide):
    links = re.findall(r"\]\(([^)#]+)(?:#[^)]*)?\)", guide.read_text(encoding="utf-8"))
    local = [link for link in links if "://" not in link]
    assert any(link.startswith("../crates/") for link in local)
    for link in local:
        assert (DOCS / link).is_file(), f"{guide.name} cites missing evidence: {link}"


def test_unimplemented_controls_have_status_and_issue():
    for line in SECURITY.read_text(encoding="utf-8").splitlines():
        if re.search(
            r"Ed25519|registry-published agent keys|revocation of agent keys|CODEOWNERS|"
            r"signed registry artifacts|HSM|KMS|reproducible (?:release )?builds|"
            r"SBOM|continuous scanning|\*\*Planned\*\*",
            line,
            re.I,
        ):
            assert "**Planned**" in line and ISSUE.search(line), line


@pytest.mark.parametrize(
    "topic",
    [
        "SOX",
        "GDPR",
        "HIPAA",
        "EU AI Act",
        "SM&CR",
        "Consumer Duty",
        "SYSC",
        "operational resilience",
    ],
)
def test_regulatory_mapping_cites_implementation(topic):
    rows = MAPPING.read_text(encoding="utf-8").splitlines()
    assert any(topic.lower() in row.lower() and "](../crates/" in row for row in rows)


@pytest.mark.parametrize("guide", [SECURITY, MAPPING], ids=lambda path: path.name)
def test_no_compliance_verdicts_or_savings_claims(guide):
    text = guide.read_text(encoding="utf-8")
    claim = re.search(
        r"\bsatisf(?:y|ies|ied)\b|100\s*%|\btime savings\b|\$[\d,.]+[km]\b|"
        r"\d+\s*%\s*(?:(?:time|cost)\s+)?reduction",
        text,
        re.I,
    )
    assert claim is None, claim.group()
