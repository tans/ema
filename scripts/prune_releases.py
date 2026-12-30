#!/usr/bin/env python3
"""Keep five formal EMA releases plus a manual full-platform fallback.

Run after a successful Desktop Release, or manually in preview mode.
Only Release records (and their attachments) are deleted; tags are untouched.
"""
import argparse
import json
import os
import re
import subprocess

KEEP = 5
SEMVER = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z")


def eligible(release):
    return (release["draft"] is False and release["prerelease"] is False
            and bool(release["published_at"]) and SEMVER.fullmatch(release["tag_name"]) is not None)


def full_platform(release):
    version = release["tag_name"][1:]
    prefix = f"EMA_{version}_"
    expected = {prefix + suffix for suffix in (
        "aarch64.dmg", "x64.dmg", "x64-setup.exe", "x64_en-US.msi",
        "amd64.deb", "amd64.AppImage", "aarch64.app.tar.gz", "x64.app.tar.gz",
        "x64-setup.exe.sig", "x64_en-US.msi.sig", "amd64.AppImage.sig",
        "aarch64.app.tar.gz.sig", "x64.app.tar.gz.sig",
    )} | {"latest.json", "SHA256SUMS"}
    actual = {asset["name"] for asset in release["assets"] if asset["size"] > 0
              and asset.get("state") == "uploaded"}
    return expected <= actual


def plan(releases, latest_id):
    if len({r["id"] for r in releases}) != len(releases):
        raise ValueError("Duplicate release IDs; abort cleanup")
    if latest_id not in {r["id"] for r in releases}:
        raise ValueError("GitHub latest release missing from listing; abort cleanup")
    formal = sorted((r for r in releases if eligible(r)),
                    key=lambda r: (r["published_at"], r["id"]), reverse=True)
    protected = {r["id"] for r in formal[:KEEP]} | {latest_id}
    full = next((r for r in formal if full_platform(r)), None)
    if full:
        protected.add(full["id"])
    return [r for r in formal if r["id"] in protected], [r for r in formal if r["id"] not in protected]


def gh_json(*args):
    return json.loads(subprocess.check_output(["gh", "api", *args], text=True))


def current_plan(repo):
    pages = gh_json("--paginate", "--slurp", f"repos/{repo}/releases?per_page=100")
    releases = [release for page in pages for release in page]
    latest = gh_json(f"repos/{repo}/releases/latest")
    return plan(releases, latest["id"])


def print_plan(keep, delete):
    print("Keep:", ", ".join(r["tag_name"] for r in keep) or "(none)", flush=True)
    print("Candidates:", ", ".join(r["tag_name"] for r in delete) or "(none)", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--apply", action="store_true", help="delete eligible unprotected Release records")
    args = parser.parse_args()
    repo = os.environ["GITHUB_REPOSITORY"]
    keep, candidates = current_plan(repo)
    print_plan(keep, candidates)
    if not args.apply:
        return
    deleted = 0
    for original in candidates:
        # Recompute the protection set and look up this exact record immediately
        # before deleting; never act on stale data or broaden the initial plan.
        _, fresh_candidates = current_plan(repo)
        fresh = next((r for r in fresh_candidates if r["id"] == original["id"]), None)
        if fresh is None:
            print(f"Skip {original['tag_name']}: no longer eligible", flush=True)
            continue
        record = gh_json(f"repos/{repo}/releases/{original['id']}")
        keys = ("id", "tag_name", "draft", "prerelease", "published_at")
        if not eligible(record) or any(record[k] != original[k] or fresh[k] != original[k] for k in keys):
            raise RuntimeError("Release record changed; abort cleanup")
        # Protect GitHub latest even if a concurrent publish changes it.
        latest = gh_json(f"repos/{repo}/releases/latest")
        if latest["id"] == record["id"]:
            print(f"Skip {record['tag_name']}: GitHub latest", flush=True)
            continue
        subprocess.run(["gh", "api", "--method", "DELETE",
                        f"repos/{repo}/releases/{record['id']}"], check=True)
        deleted += 1
        print(f"Deleted Release {record['tag_name']} (id {record['id']}); tag retained", flush=True)
    kept, remaining = current_plan(repo)
    print(f"Deleted {deleted} Release(s).", flush=True)
    print_plan(kept, remaining)


if __name__ == "__main__":
    main()
