import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

TARGETS = (
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
)
# Each archive holds the `ag` and `az` binaries. The az- copies are for
# `az update` in releases from before the rename, which asks for them by
# name, as it asks for the az_<version>_checksums.txt file.
ARCHIVES = tuple(f"{name}-{target}.tar.gz" for name in ("ag", "az") for target in TARGETS)


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True).strip()


def latest_tag():
    args = ["gh", "api", "repos/{owner}/{repo}/releases/latest", "--jq", ".tag_name"]
    done = subprocess.run(args, capture_output=True, text=True)
    if done.returncode == 0:
        return done.stdout.strip()
    if "HTTP 404" in done.stderr:
        return None
    raise subprocess.CalledProcessError(done.returncode, args, done.stdout, done.stderr)


def make_latest(tag, latest):
    return latest is None or version(tag) > version(latest)


def version(tag):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ValueError("Expected a stable release tag such as v1.2.3")
    return tuple(map(int, tag[1:].split(".")))


def release(tag, expected_sha):
    version(tag)
    info = json.loads(gh("release", "view", tag, "--json",
                         "tagName,isDraft,isPrerelease,targetCommitish,assets"))
    sha = gh("api", f"repos/{{owner}}/{{repo}}/commits/refs/tags/{tag}", "--jq", ".sha")
    if info["tagName"] != tag or info["isPrerelease"] or not re.fullmatch("[0-9a-f]{40}", sha):
        raise ValueError("Expected a stable release and an existing commit")
    if expected_sha and sha != expected_sha:
        raise ValueError("The tag moved from the expected commit")
    if info["isDraft"] and info["targetCommitish"] != sha:
        raise ValueError("The draft target must equal the tagged commit")
    manifest = gh("api", f"repos/{{owner}}/{{repo}}/contents/Cargo.toml?ref={sha}",
                  "-H", "Accept: application/vnd.github.raw+json")
    if tomllib.loads(manifest)["workspace"]["package"]["version"] != tag[1:]:
        raise ValueError("The tag does not match the crate version")
    return sha, info


def collect(artifacts, directory):
    """Take each archive only from the artifact of its own target.

    A build job runs the code of all dependencies, so its artifact can hold
    any file, also one with the name of the signed macOS archive.
    """
    expected = sorted(f"ag-{target}/{name}-{target}.tar.gz"
                      for target in TARGETS for name in ("ag", "az"))
    found = sorted(str(path.relative_to(artifacts)) for path in artifacts.rglob("*")
                   if not path.is_dir() or not any(path.iterdir()))
    if found != expected:
        raise ValueError(f"Expected the artifacts {expected}, found {found}")
    directory.mkdir()
    for name in expected:
        shutil.copy(artifacts / name, directory)


def checksums(directory):
    lines = []
    for name in ARCHIVES:
        with (directory / name).open("rb") as archive:
            digest = hashlib.file_digest(archive, "sha256").hexdigest()
        lines.append(f"{digest}  {name}\n")
    return "".join(lines).encode("ascii")


def verify_signed(built, signed):
    """Stop unless the macOS archives are the ones that the sign job packed."""
    macos = [line for line in built.decode("ascii").splitlines()
             if line.endswith("-apple-darwin.tar.gz")]
    if sorted(signed.splitlines()) != sorted(macos):
        raise ValueError("The macOS archives differ from the signed ones")


def verify_download(directory, checksum_name, expected):
    actual = checksums(directory)
    if actual != (directory / checksum_name).read_bytes():
        raise ValueError("The release archives do not match the checksum file")
    if expected is not None and actual != expected:
        raise ValueError("The downloaded archives differ from the build")


def verify_assets(tag, info, checksum_name, expected):
    names = sorted(asset["name"] for asset in info["assets"])
    if names != sorted((*ARCHIVES, checksum_name)):
        raise ValueError(f"Expected {len(ARCHIVES)} archives and one checksum file")
    with tempfile.TemporaryDirectory() as temp:
        directory = Path(temp)
        gh("release", "download", tag, "--dir", temp)
        verify_download(directory, checksum_name, expected)


def publish(tag, expected_sha, artifacts, signed):
    sha, info = release(tag, expected_sha)
    checksum_name = f"az_{tag[1:]}_checksums.txt"
    if not info["isDraft"]:
        verify_assets(tag, info, checksum_name, None)
        return
    directory = artifacts.with_name("release-archives")
    collect(artifacts, directory)
    expected = checksums(directory)
    verify_signed(expected, signed)
    checksum_file = directory / checksum_name
    checksum_file.write_bytes(expected)
    gh("release", "upload", tag, *(str(directory / name) for name in ARCHIVES),
       str(checksum_file), "--clobber")
    _, info = release(tag, sha)
    verify_assets(tag, info, checksum_name, expected)
    if info["isDraft"]:
        latest = make_latest(tag, latest_tag())
        gh("release", "edit", tag, "--draft=false", f"--latest={str(latest).lower()}")


if __name__ == "__main__":
    command, tag, expected_sha = sys.argv[1:4]
    if command == "resolve":
        sha, info = release(tag, expected_sha)
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            output.write(f"tag={tag}\nsha={sha}\ndraft={str(info['isDraft']).lower()}\n")
    elif command == "publish":
        publish(tag, expected_sha, Path(sys.argv[4]), os.environ["SIGNED_CHECKSUMS"])
    else:
        raise SystemExit("Expected resolve or publish")
