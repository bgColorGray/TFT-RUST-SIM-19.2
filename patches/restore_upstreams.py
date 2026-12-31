#!/usr/bin/env python3
"""Restore third-party upstream repositories and re-apply our local patches and added files.

Usage (from repo root):
    python3 patches/restore_upstreams.py          # clone missing repos + apply patches
    python3 patches/restore_upstreams.py --check  # dry-run check without modifying files
"""
import argparse
import json
import os
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PATCH_ROOT = os.path.join(ROOT, "patches/upstream")


def run(cmd, cwd=None, check=True):
    return subprocess.run(cmd, cwd=cwd, check=check, text=True, capture_output=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()

    with open(os.path.join(PATCH_ROOT, "manifest.json")) as f:
        manifest = json.load(f)

    failed = False
    for key, info in manifest.items():
        dest = os.path.join(ROOT, info["path"])
        rdir = os.path.join(PATCH_ROOT, key)
        print(f"== {key} -> {info['path']} (upstream {info['commit'][:10]})")
        if not os.path.exists(os.path.join(dest, ".git")):
            if args.check:
                print("   missing clone (dry-run)")
                failed = True
                continue
            os.makedirs(os.path.dirname(dest), exist_ok=True)
            subprocess.run(["git", "clone", info["url"], dest], check=True)
            run(["git", "checkout", info["commit"]], cwd=dest)
        else:
            head = run(["git", "rev-parse", "HEAD"], cwd=dest).stdout.strip()
            if head != info["commit"]:
                print(f"   NOTE: existing checkout HEAD is {head[:10]} (expected {info['commit'][:10]})")

        patch_file = os.path.join(rdir, "changes.patch")
        if os.path.exists(patch_file) and os.path.getsize(patch_file) > 0:
            if args.check:
                r = run(["git", "apply", "--check", patch_file], cwd=dest, check=False)
                if r.returncode != 0:
                    # Might already be applied
                    r2 = run(["git", "apply", "--check", "-R", patch_file], cwd=dest, check=False)
                    if r2.returncode != 0:
                        print("   patch check FAILED:", r.stderr.strip()[:200])
                        failed = True
            else:
                r = run(["git", "apply", patch_file], cwd=dest, check=False)
                if r.returncode != 0:
                    r2 = run(["git", "apply", "-R", "--check", patch_file], cwd=dest, check=False)
                    if r2.returncode == 0:
                        print("   patch already applied, skipping")
                    else:
                        print("   patch apply FAILED:", r.stderr.strip()[:300])
                        failed = True

        if not args.check:
            for rel in info["added_files"]:
                src = os.path.join(rdir, "files", rel)
                dst = os.path.join(dest, rel)
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                shutil.copy2(src, dst)

    if failed:
        sys.exit(1)
    print("Done.")


if __name__ == "__main__":
    main()
