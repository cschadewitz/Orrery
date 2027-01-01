#!/usr/bin/env python3
"""Reads the simulator run's result bundle and proves what ran (ios-app.yml).

Usage: xcresult-evidence.py <tests.json> <attachments-dir> <out-dir> [watch]

  tests.json       `xcrun xcresulttool get test-results tests --path <bundle>` (Xcode 16+)
  attachments-dir  `xcrun xcresulttool export attachments --path <bundle> --output-path <dir>`
  out-dir          where evidence.md and evidence.json are written

Lists every test case with its result and counts, then checks that each screen ran at both
text sizes and that each screen's accessibility audit ran. ScreenAuditTests keeps the
screenshot `audit-<screen>-<size>` only after `performAccessibilityAudit()` returned, so an
attachment with that name is the evidence that the audit ran and passed; an audit that ran and
found issues shows as the test's failure messages, listed with it. Exits 1 if any expected test
is missing or did not pass, or if any expected audit attachment is missing. With `watch` the
bundle is the Watch app's (#2480) and WatchScreenTests' boards are expected instead.
"""

import json
import os
import re
import sys

# Kept in step with ScreenAuditTests.swift and FixtureBundleTests.swift.
SCREENS = {
    "attention": "Attention",
    "approval": "ApprovalSummary",
    "runs": "Runs",
    "run-detail": "RunDetail",
    "artifact": "SafeArtifact",
    "connection": "Connection",
}
SIZES = {"standard": "Standard", "largest": "Largest"}
CONNECTIONS = ["connected", "offline", "reconnecting", "offline-empty", "revoked", "unavailable"]
OTHER_TESTS = [
    "ScreenAuditTests/testConnectionStatesOnAttention()",
    "ScreenAuditTests/testNothingOffersToAct()",
    # Commands (#476): a gate's answer stays on the desktop, and the cancel confirm sheet, at both sizes.
    "ScreenAuditTests/testAnswerOnDesktopStandard()",
    "ScreenAuditTests/testAnswerOnDesktopLargest()",
    "ScreenAuditTests/testCancelConfirmStandard()",
    "ScreenAuditTests/testCancelConfirmLargest()",
    # Phone gates (protocol 2.172): Continue and Stop the run, and the confirm sheet, at both sizes.
    "ScreenAuditTests/testPhoneGateStandard()",
    "ScreenAuditTests/testPhoneGateLargest()",
    "ScreenAuditTests/testViewOnlyPhonesSayHowToEnableCommands()",
    "FixtureBundleTests/testTheBundledFixturesDecode()",
    "FixtureBundleTests/testEveryConnectionFixtureMakesASnapshot()",
    "FixtureBundleTests/testEveryScreenHasADestination()",
    "FixtureBundleTests/testTheBundledCommandFixturesDecode()",
    "FixtureBundleTests/testThePhoneGateFixturesDecode()",
    # Pairing: the scan button without a camera scanner, and paste still offered.
    "PairingScreenTests/testScanWithoutACameraSaysWhyAndKeepsPaste()",
]

# Kept in step with WatchScreenTests.swift: each synthetic board, at both sizes.
WATCH_BOARDS = {
    "waiting": "Waiting",
    "clear": "Clear",
    "unpaired": "Unpaired",
    "expired": "Expired",
    "unreachable": "Unreachable",
    "locked": "Locked",
}
WATCH_OTHER_TESTS = ["WatchScreenTests/testNothingOffersToAct()"]


def test_cases(node, out):
    if node.get("nodeType") == "Test Case":
        out.append(node)
    for child in node.get("children", []) or []:
        test_cases(child, out)
    return out


def failure_messages(node, out):
    if node.get("nodeType") == "Failure Message":
        out.append(node.get("name", ""))
    for child in node.get("children", []) or []:
        failure_messages(child, out)
    return out


def short_id(case):
    """`Suite/testName()` from a node identifier, whatever prefix Xcode puts in front."""
    ident = case.get("nodeIdentifier") or case.get("name", "")
    parts = ident.split("/")
    return "/".join(parts[-2:]) if len(parts) >= 2 else ident


def attachment_names(directory):
    manifest = os.path.join(directory, "manifest.json")
    names = []
    if os.path.exists(manifest):
        with open(manifest) as f:
            for entry in json.load(f):
                for att in entry.get("attachments", []):
                    names.append(att.get("suggestedHumanReadableName") or att.get("exportedFileName", ""))
    return names


def has_attachment(names, label):
    # Xcode appends a counter and a UUID to the name it suggests: `audit-runs-standard_0_<uuid>.png`.
    pattern = re.compile("^" + re.escape(label) + r"(?:[_.\s]|$)")
    return any(pattern.match(n) for n in names)


def main():
    tests_json, attachments_dir, out_dir = sys.argv[1:4]
    watch = sys.argv[4:] == ["watch"]
    suite, screens = ("WatchScreenTests", WATCH_BOARDS) if watch else ("ScreenAuditTests", SCREENS)
    audit_prefix = "audit-watch" if watch else "audit"
    connections = [] if watch else CONNECTIONS
    with open(tests_json) as f:
        data = json.load(f)
    cases = []
    for root in data.get("testNodes", []):
        test_cases(root, cases)
    results = {short_id(c): c.get("result", "unknown") for c in cases}
    failures = {short_id(c): failure_messages(c, []) for c in cases}
    names = attachment_names(attachments_dir)

    expected_tests = [
        f"{suite}/test{method}{size}()" for method in screens.values() for size in SIZES.values()
    ] + (WATCH_OTHER_TESTS if watch else OTHER_TESTS)
    expected_audits = [f"{audit_prefix}-{s}-{z}" for s in screens for z in SIZES] + [
        f"audit-attention-{c}-standard" for c in connections
    ]

    problems = []
    for t in expected_tests:
        r = results.get(t)
        if r is None:
            problems.append(f"missing test: {t}")
        elif r != "Passed":
            problems.append(f"test did not pass: {t} ({r})")
    audits_found = {a: has_attachment(names, a) for a in expected_audits}
    for a, ok in audits_found.items():
        if not ok:
            problems.append(f"no passing accessibility audit: {a}")

    counts = {}
    for r in results.values():
        counts[r] = counts.get(r, 0) + 1

    lines = ["## Watch app test evidence" if watch else "## iOS app test evidence", ""]
    lines.append(
        f"{len(results)} test cases: " + ", ".join(f"{n} {r}" for r, n in sorted(counts.items()))
    )
    lines.append("")
    lines.append("### Screens by text size: test result, and whether the accessibility audit passed")
    lines.append("")
    lines.append("| Screen | standard | largest (AccessibilityXXXL) |")
    lines.append("| --- | --- | --- |")
    for s, method in screens.items():
        cells = []
        for z, zname in SIZES.items():
            t = f"{suite}/test{method}{zname}()"
            r = results.get(t, "missing")
            if audits_found[f"{audit_prefix}-{s}-{z}"]:
                audit = "audit passed"
            elif failures.get(t):
                audit = "failed: " + "; ".join(failures[t])
            else:
                audit = "no audit result"
            cells.append(f"{r}, {audit}")
        lines.append(f"| {s} | " + " | ".join(cells) + " |")
    lines.append("")
    if connections:
        lines.append("### Connection states on Attention (standard size)")
        lines.append("")
        for c in connections:
            ok = audits_found[f"audit-attention-{c}-standard"]
            lines.append(f"- {c}: {'audit passed' if ok else 'no passing audit'}")
        lines.append("")
    lines.append("### Every test case")
    lines.append("")
    for t in sorted(results):
        detail = "; ".join(failures.get(t, []))
        lines.append(f"- `{t}`: {results[t]}" + (f" ({detail})" if detail else ""))
    lines.append("")
    if problems:
        lines.append("### Problems")
        lines.append("")
        lines.extend(f"- {p}" for p in problems)
    else:
        lines.append(
            f"All {len(expected_tests)} expected tests passed and all {len(expected_audits)} "
            "expected accessibility audits ran and passed."
        )

    os.makedirs(out_dir, exist_ok=True)
    report = "\n".join(lines) + "\n"
    with open(os.path.join(out_dir, "evidence.md"), "w") as f:
        f.write(report)
    with open(os.path.join(out_dir, "evidence.json"), "w") as f:
        json.dump(
            {"results": results, "failures": failures, "counts": counts, "audits": audits_found, "problems": problems},
            f,
            indent=2,
            sort_keys=True,
        )
    print(report)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as f:
            f.write(report)
    if problems:
        for p in problems:
            print(f"::error::{p}")
        sys.exit(1)


if __name__ == "__main__":
    main()
