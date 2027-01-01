#!/usr/bin/env python3
"""Checks an Orrery Companion archive or export before anything leaves the runner (ios-testflight.yml).

Usage: archive-check.py --mode MODE --app APP --entitlements PLIST --bundle-id ID
                        --version X.Y.Z --build N.N --report DIR
                        [--archive-info PLIST] [--watch-entitlements PLIST]

  --mode unsigned       the unsigned Release archive of the validate job. APP has no signature,
                        so PLIST is the entitlements file the target names (CODE_SIGN_ENTITLEMENTS).
  --mode signed         the development-signed archive of the upload job. PLIST is what
                        `codesign -d --entitlements` reads from APP.
  --mode distribution   the App Store export (the .app inside the .ipa) the upload job sends.
                        PLIST is what codesign reads from it.

  --watch-entitlements is what codesign reads from the embedded Watch app (#2480), required when a
  mode is signed. The Watch app names no entitlements file, so an unsigned archive has none.

  The team id, when a mode is signed, comes from the EXPECTED_TEAM_ID environment variable and
  is never written to the report: the report is an artifact, and artifacts are not masked.

Checks the bundle id, the version and build number (in the app's Info.plist and, with
--archive-info, in the archive's), the Info.plist keys the app must and must not have, that the
one Watch app and no app extension rides along, the same of that Watch app, and that the
entitlements hold the expected capabilities and nothing else. Writes report.md and report.json to DIR and exits 1 on any
mismatch.
"""

import argparse
import json
import os
import plistlib
import re
import sys

MODES = ("unsigned", "signed", "distribution")

# Capabilities: every entitlement that is not one of the signing keys below. The app asks for
# push (App/OrreryCompanion.entitlements) and nothing else. The value follows the profile: a
# development profile allows `development`, the App Store profile turns it into `production`.
CAPABILITIES = {
    "aps-environment": {"unsigned": "development", "signed": "development", "distribution": "production"},
}

# Keys the signing step adds from the profile. Never in the source file; each value is checked.
SIGNING_KEYS = {
    "application-identifier",
    "com.apple.developer.team-identifier",
    "get-task-allow",
    "keychain-access-groups",
    "beta-reports-active",
}

# Info.plist: what must be there, with the value where it is fixed.
INFO_REQUIRED = {
    "CFBundlePackageType": "APPL",
    "CFBundleDisplayName": "Orrery",
    "ITSAppUsesNonExemptEncryption": False,
    "LSRequiresIPhoneOS": True,
    "MinimumOSVersion": "18.0",
    "UIDeviceFamily": [1],
}
# The embedded Watch app: its folder, its id after the iPhone app's, and its Info.plist. It asks for
# no capability and shows no privacy prompt.
WATCH_APP = "Orrery Watch.app"
WATCH_ID_SUFFIX = ".watchkitapp"
WATCH_INFO_REQUIRED = {
    "CFBundlePackageType": "APPL",
    "CFBundleDisplayName": "Orrery",
    "ITSAppUsesNonExemptEncryption": False,
    "WKApplication": True,
    "MinimumOSVersion": "10.0",
    "UIDeviceFamily": [4],
}
# Privacy prompts the app may show. A new NS*UsageDescription key fails until it is added here.
# NSFaceIDUsageDescription (#476): the confirmation key asks for Face ID or the passcode before each command.
# NSPhotoLibraryAddUsageDescription (#2548): the share sheet of a run's file offers Save Image, and iOS
# ends an app that saves to Photos without saying why. Adding only: the app cannot read Photos.
USAGE_DESCRIPTIONS = {"NSCameraUsageDescription", "NSFaceIDUsageDescription", "NSPhotoLibraryAddUsageDescription"}
# Keys that would widen what the app does without a review of this list.
INFO_FORBIDDEN = {"UIBackgroundModes", "WKBackgroundModes", "UIFileSharingEnabled", "LSSupportsOpeningDocumentsInPlace"}
# Bundles that would bring their own entitlements and capabilities.
NESTED_BUNDLE_DIRS = ("PlugIns", "Extensions", "AppClips", "SystemExtensions")

UNRESOLVED = re.compile(r"\$\([A-Za-z0-9_:]+\)|\$\{[A-Za-z0-9_:]+\}")


class Report:
    def __init__(self):
        self.checks = []

    def check(self, name, ok, detail=""):
        self.checks.append({"check": name, "ok": bool(ok), "detail": detail})

    @property
    def ok(self):
        return all(c["ok"] for c in self.checks)


def load_plist(path):
    with open(path, "rb") as handle:
        return plistlib.load(handle)


def walk_strings(value, path=""):
    if isinstance(value, str):
        yield path, value
    elif isinstance(value, dict):
        for key, item in value.items():
            yield from walk_strings(item, f"{path}.{key}" if path else key)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            yield from walk_strings(item, f"{path}[{index}]")


def check_info(report, info, args, bundle_id, required, usage_allowed):
    report.check("CFBundleIdentifier", info.get("CFBundleIdentifier") == bundle_id,
                 f"{info.get('CFBundleIdentifier')!r}, expected {bundle_id!r}")
    report.check("CFBundleShortVersionString", info.get("CFBundleShortVersionString") == args.version,
                 f"{info.get('CFBundleShortVersionString')!r}, expected {args.version!r}")
    report.check("CFBundleVersion", info.get("CFBundleVersion") == args.build,
                 f"{info.get('CFBundleVersion')!r}, expected {args.build!r}")
    for key, expected in required.items():
        actual = info.get(key)
        report.check(f"Info.plist {key}", actual == expected and type(actual) is type(expected),
                     f"{actual!r}, expected {expected!r}")
    usage = sorted(k for k in info if k.startswith("NS") and k.endswith("UsageDescription"))
    unexpected = [k for k in usage if k not in usage_allowed]
    report.check("Info.plist privacy prompts are the expected ones", not unexpected,
                 f"present {usage}; not allowed {unexpected}" if unexpected else f"present {usage}")
    for key in usage:
        report.check(f"Info.plist {key} has text", isinstance(info[key], str) and info[key].strip() != "")
    forbidden = sorted(k for k in INFO_FORBIDDEN if k in info)
    report.check("Info.plist has no key that widens the app", not forbidden, ", ".join(forbidden))
    ats = info.get("NSAppTransportSecurity", {})
    report.check("Info.plist keeps App Transport Security on",
                 not (isinstance(ats, dict) and ats.get("NSAllowsArbitraryLoads") is True))
    unresolved = [p for p, s in walk_strings(info) if UNRESOLVED.search(s)]
    report.check("Info.plist has no unresolved build setting", not unresolved, ", ".join(unresolved))


def check_archive_info(report, archive_info, args):
    props = archive_info.get("ApplicationProperties", {})
    report.check("archive CFBundleIdentifier", props.get("CFBundleIdentifier") == args.bundle_id,
                 repr(props.get("CFBundleIdentifier")))
    report.check("archive CFBundleShortVersionString", props.get("CFBundleShortVersionString") == args.version,
                 repr(props.get("CFBundleShortVersionString")))
    report.check("archive CFBundleVersion", props.get("CFBundleVersion") == args.build,
                 repr(props.get("CFBundleVersion")))


def contents(app, directory):
    path = os.path.join(app, directory)
    return sorted(os.listdir(path)) if os.path.isdir(path) else []


def check_bundle(report, app, mode, watch):
    nested = [d for d in NESTED_BUNDLE_DIRS if contents(app, d)]
    report.check("no app extension or app clip in the bundle", not nested, ", ".join(nested))
    report.check("the Watch folder holds exactly the expected app", contents(app, "Watch") == watch,
                 f"{contents(app, 'Watch')}, expected {watch}")
    profile = os.path.isfile(os.path.join(app, "embedded.mobileprovision"))
    if mode == "unsigned":
        report.check("no provisioning profile in the unsigned archive", not profile)
    else:
        report.check("a provisioning profile is embedded", profile)


def check_entitlements(report, ents, mode, bundle_id, capability_values, team):
    capabilities = sorted(k for k in ents if k not in SIGNING_KEYS)
    expected = sorted(capability_values)
    report.check("capabilities are exactly the expected ones", capabilities == expected,
                 f"present {capabilities}, expected {expected}")
    for key, values in capability_values.items():
        report.check(f"entitlement {key}", ents.get(key) == values[mode],
                     f"{ents.get(key)!r}, expected {values[mode]!r}")
    signing = sorted(k for k in ents if k in SIGNING_KEYS)
    if mode == "unsigned":
        report.check("the source entitlements hold no signing key", not signing, ", ".join(signing))
        return
    app_id = f"{team}.{bundle_id}"
    report.check("application-identifier is <team>." + bundle_id, ents.get("application-identifier") == app_id)
    report.check("com.apple.developer.team-identifier is the team", ents.get("com.apple.developer.team-identifier") == team)
    want_debug = mode == "signed"
    report.check(f"get-task-allow is {str(want_debug).lower()}", ents.get("get-task-allow", False) is want_debug)
    groups = ents.get("keychain-access-groups", [app_id])
    report.check("keychain-access-groups stay within the app's own group",
                 isinstance(groups, list) and all(g in (app_id, f"{team}.*") for g in groups))
    if "beta-reports-active" in ents:
        report.check("beta-reports-active only on the App Store export",
                     mode == "distribution" and ents["beta-reports-active"] is True)


class Prefixed:
    """The same report, with every check named as the Watch app's."""

    def __init__(self, report, prefix):
        self.report, self.prefix = report, prefix

    def check(self, name, ok, detail=""):
        self.report.check(self.prefix + name, ok, detail)


def check_watch(report, args, team):
    report = Prefixed(report, "Watch app: ")
    app = os.path.join(args.app, "Watch", WATCH_APP)
    info_path = os.path.join(app, "Info.plist")
    if not os.path.isfile(info_path):
        report.check("is embedded", False, WATCH_APP)
        return
    bundle_id = args.bundle_id + WATCH_ID_SUFFIX
    info = load_plist(info_path)
    check_info(report, info, args, bundle_id, WATCH_INFO_REQUIRED, set())
    report.check("WKCompanionAppBundleIdentifier", info.get("WKCompanionAppBundleIdentifier") == args.bundle_id,
                 f"{info.get('WKCompanionAppBundleIdentifier')!r}, expected {args.bundle_id!r}")
    check_bundle(report, app, args.mode, [])
    if args.mode == "unsigned":
        return
    if not args.watch_entitlements:
        report.check("--watch-entitlements is given", False)
        return
    check_entitlements(report, load_plist(args.watch_entitlements), args.mode, bundle_id, {}, team)


def redact(text, team):
    return text.replace(team, "<team>") if team else text


def write_report(report, args, team, out):
    os.makedirs(out, exist_ok=True)
    checks = [dict(c, detail=redact(c["detail"], team)) for c in report.checks]
    summary = {
        "mode": args.mode,
        "bundle_id": args.bundle_id,
        "version": args.version,
        "build": args.build,
        "ok": report.ok,
        "checks": checks,
    }
    with open(os.path.join(out, "report.json"), "w", encoding="utf-8") as handle:
        json.dump(summary, handle, indent=2)
        handle.write("\n")
    failed = sum(1 for c in checks if not c["ok"])
    lines = [
        f"### Archive check ({args.mode}): {'passed' if report.ok else f'{failed} failed'}",
        "",
        f"{args.bundle_id} {args.version} ({args.build})",
        "",
        "| Result | Check | Detail |",
        "| --- | --- | --- |",
    ]
    for c in checks:
        detail = c["detail"].replace("|", "\\|")
        lines.append(f"| {'pass' if c['ok'] else 'FAIL'} | {c['check']} | {detail} |")
    with open(os.path.join(out, "report.md"), "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    return "\n".join(lines)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--mode", choices=MODES, required=True)
    parser.add_argument("--app", required=True)
    parser.add_argument("--entitlements", required=True)
    parser.add_argument("--archive-info")
    parser.add_argument("--watch-entitlements")
    parser.add_argument("--bundle-id", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--build", required=True)
    parser.add_argument("--report", required=True)
    args = parser.parse_args(argv)

    team = os.environ.get("EXPECTED_TEAM_ID", "")
    report = Report()
    if args.mode != "unsigned":
        report.check("EXPECTED_TEAM_ID is set", re.fullmatch(r"[A-Z0-9]{10}", team) is not None)
    check_info(report, load_plist(os.path.join(args.app, "Info.plist")), args, args.bundle_id, INFO_REQUIRED,
               USAGE_DESCRIPTIONS)
    if args.archive_info:
        check_archive_info(report, load_plist(args.archive_info), args)
    check_bundle(report, args.app, args.mode, [WATCH_APP])
    check_entitlements(report, load_plist(args.entitlements), args.mode, args.bundle_id, CAPABILITIES, team)
    check_watch(report, args, team)

    print(write_report(report, args, team, args.report))
    if not report.ok:
        for c in report.checks:
            if not c["ok"]:
                print(f"::error title=Archive check ({args.mode})::{redact(c['check'], team)} {redact(c['detail'], team)}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
