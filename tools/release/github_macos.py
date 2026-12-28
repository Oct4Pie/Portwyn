#!/usr/bin/env python3
"""GitHub release signing and private SDK setup on a release Mac; no publication."""
import argparse
import base64
import json
import os
from pathlib import Path
import secrets
import shlex
import shutil
import subprocess
import sys
import tarfile
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.release.github_build import ROOT, CACHE, digest, run
from tools.release.github_release import fetch, json_file
from tools.msc import msc_sdk


def location():
    # A self-hosted Mac qualifies only when its runner sets PORTWYN_RELEASE_RUNNER
    # and cleans RUNNER_TEMP around every job.
    runner = os.environ.get("RUNNER_ENVIRONMENT")
    release_mac = runner == "self-hosted" and os.environ.get("PORTWYN_RELEASE_RUNNER") == "1"
    if sys.platform != "darwin" or not (runner == "github-hosted" or release_mac):
        raise ValueError("credential setup requires a hosted Mac or the release runner")
    return Path(os.environ["RUNNER_TEMP"])


def private_file(path, encoded):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "wb") as output:
        output.write(base64.b64decode(encoded, validate=True))


def setup_keychain():
    root = location()
    keychain = root / "portwyn-signing.keychain-db"
    original = run("security", "list-keychains", "-d", "user", capture_output=True, text=True).stdout
    entries = shlex.split(original)
    json_file(root / "portwyn-original-keychains.json", entries)
    password = secrets.token_urlsafe(32)
    private_file(root / "portwyn-developer-id.p12", os.environ["PORTWYN_DEVELOPER_ID_P12"])
    # Capture all output: security errors must never include command arguments.
    invoke = lambda *args: run("security", *args, capture_output=True)
    invoke("create-keychain", "-p", password, keychain)
    invoke("set-keychain-settings", "-lut", "21600", keychain)
    invoke("unlock-keychain", "-p", password, keychain)
    invoke("import", root / "portwyn-developer-id.p12", "-k", keychain,
           "-P", os.environ["PORTWYN_DEVELOPER_ID_PASSWORD"], "-T", "/usr/bin/codesign")
    invoke("set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", password, keychain)
    invoke("list-keychains", "-d", "user", "-s", keychain, *entries)
    (root / "portwyn-developer-id.p12").unlink()


def setup_notary_key():
    private_file(location() / "portwyn-notary.p8", os.environ["PORTWYN_NOTARY_KEY_P8"])


def cleanup():
    root = location()
    original = root / "portwyn-original-keychains.json"
    if original.is_file():
        run("security", "list-keychains", "-d", "user", "-s",
            *json.loads(original.read_text()), capture_output=True)
    keychain = root / "portwyn-signing.keychain-db"
    if keychain.exists():
        run("security", "delete-keychain", keychain, capture_output=True)
    for name in ("portwyn-notary.p8", "portwyn-developer-id.p12", "portwyn-original-keychains.json"):
        (root / name).unlink(missing_ok=True)
    (root / "portwyn-private-sdk.tar.gz").unlink(missing_ok=True)
    shutil.rmtree(root / "portwyn-private-sdk", ignore_errors=True)


def sdk():
    root = location()
    archive = root / "portwyn-private-sdk.tar.gz"
    destination = root / "portwyn-private-sdk"
    local = os.environ.get("PORTWYN_MSC_SDK_DIR", "")
    if local:
        # Kept on the release Mac itself; the pin still checks every file.
        if os.environ.get("PORTWYN_RELEASE_RUNNER") != "1":
            raise ValueError("PORTWYN_MSC_SDK_DIR is only read on the release Mac")
        msc_sdk.verify(local)
        run("/usr/bin/ditto", "--rsrc", "--extattr", local, destination)
    else:
        fetch(os.environ["PORTWYN_MSC_SDK_URL"], archive, os.environ["PORTWYN_MSC_SDK_SHA256"])
        destination.mkdir()
        with tarfile.open(archive, "r:gz") as source:
            source.extractall(destination, filter="data")
        archive.unlink()
    msc_sdk.verify(destination)
    with open(os.environ["GITHUB_ENV"], "a") as output:
        output.write(f"PORTWYN_KOSMICKRISP_MSC_SDK={destination}\n")
        output.write(f"PORTWYN_KOSMICKRISP_SOURCE_DIR={CACHE}/results/msc-backend-github/source\n")
        output.write(f"PORTWYN_KOSMICKRISP_OUTPUT_DIR={CACHE}/results/msc-backend-github/driver\n")


def installed(formula):
    return subprocess.run(["brew", "list", "--versions", formula], capture_output=True).returncode == 0


def toolchains():
    location()
    # A local, non-Git tap lets Homebrew verify the archived formula's bottle
    # digests. Never update the accepted driver compiler pin incidentally.
    tap = Path(run("brew", "--repository", "portwyn/build", capture_output=True, text=True).stdout.strip())
    if not tap.is_dir():
        run("brew", "tap-new", "--no-git", "portwyn/build")
    spec = json.loads((ROOT / "config/github-host-toolchains.json").read_text())
    for formula in spec["formulae"]:
        path = tap / "Formula" / (formula["name"] + ".rb")
        if not path.is_file() or digest(path) != formula["sha256"]:
            path.unlink(missing_ok=True)
            fetch(formula["url"], path, formula["sha256"])
            run("brew", "reinstall" if installed("portwyn/build/" + formula["name"]) else "install",
                "--force-bottle", "portwyn/build/" + formula["name"])
    for name, expected in (("llvm", "23.1.7"), ("llvm@15", "15.0.7")):
        prefix = Path(run("brew", "--prefix", "portwyn/build/" + name, capture_output=True, text=True).stdout.strip())
        observed = run(prefix / "bin/llvm-config", "--version", capture_output=True, text=True).stdout.strip()
        if observed != expected:
            raise ValueError("host compiler version mismatch")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["keychain", "notary-key", "cleanup", "sdk", "toolchains"])
    args = parser.parse_args()
    try:
        {"keychain": setup_keychain, "notary-key": setup_notary_key,
         "cleanup": cleanup, "sdk": sdk, "toolchains": toolchains}[args.command]()
    except Exception:
        # URLs, private-key data and security command arguments are never logs.
        print("Ephemeral signing/SDK setup failed. Check the release environment configuration.", file=sys.stderr)
        sys.exit(1)
