#!/usr/bin/env python3
"""Publish Freeloid release binaries to a Forgejo release.

Default mode is a dry run. Pass --upload to create the release and upload the
raw binaries (no archives, licenses or checksum files).
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import sys
import uuid
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import Request, urlopen


def read_version(path: Path) -> int:
    value = path.read_text(encoding="utf-8").strip()
    if not value.isdigit() or int(value) <= 0:
        raise SystemExit(f"{path}: version must be a positive integer")
    return int(value)


def api_request(method: str, url: str, auth: str, data: bytes | None = None, headers=None):
    request_headers = {
        "Accept": "application/json",
        "Authorization": auth,
        "User-Agent": "freeloid-release-publisher",
    }
    if headers:
        request_headers.update(headers)
    request = Request(url, data=data, headers=request_headers, method=method)
    try:
        with urlopen(request, timeout=60) as response:
            body = response.read()
            return response.status, json.loads(body) if body else None
    except HTTPError as error:
        body = error.read().decode("utf-8", "replace")
        return error.code, body


def upload_asset(api_base: str, repo: str, release_id: int, auth: str, name: str, path: Path):
    boundary = f"----freeloid-{uuid.uuid4().hex}"
    content = path.read_bytes()
    payload = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="attachment"; filename="{name}"\r\n'
        "Content-Type: application/octet-stream\r\n\r\n"
    ).encode() + content + f"\r\n--{boundary}--\r\n".encode()
    url = f"{api_base}/repos/{repo}/releases/{release_id}/assets?name={quote(name, safe='')}"
    status, response = api_request(
        "POST",
        url,
        auth,
        payload,
        {"Content-Type": f"multipart/form-data; boundary={boundary}"},
    )
    if status not in (200, 201):
        raise SystemExit(f"asset upload failed for {name}: HTTP {status}: {response}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", type=int, help="release integer (defaults to VERSION file)")
    parser.add_argument("--repo", default="irratium/freeloid")
    parser.add_argument(
        "--api-url",
        default=os.environ.get("FREELOID_FORGEJO_API", "http://127.0.0.1:60403/api/v1"),
    )
    parser.add_argument("--linux", type=Path, default=None)
    parser.add_argument("--windows", type=Path, default=None)
    parser.add_argument("--body", default="")
    parser.add_argument(
        "--upload",
        action="store_true",
        help="actually create/update the Forgejo release and upload assets",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    version_file = repo_root / "VERSION"
    version = args.version if args.version is not None else read_version(version_file)
    if version <= 0:
        raise SystemExit("version must be a positive integer")
    if version_file.exists() and args.version is not None:
        file_version = read_version(version_file)
        if args.version != file_version:
            raise SystemExit(
                f"--version {args.version} does not match VERSION file ({file_version})"
            )
    tag = f"v{version}"
    linux_name = f"Freeloid-{version}-linux-x64-portable"
    windows_name = f"Freeloid-{version}-windows-x64-portable.exe"
    linux_path = (
        args.linux
        if args.linux is not None
        else repo_root / "build" / linux_name
    )
    windows_path = (
        args.windows
        if args.windows is not None
        else repo_root / "build" / windows_name
    )
    assets = [
        (linux_name, linux_path),
        (windows_name, windows_path),
    ]
    missing = [str(path) for _, path in assets if not path.is_file()]
    if missing:
        raise SystemExit("missing release binaries: " + ", ".join(missing))

    api_base = args.api_url.rstrip("/")
    token = os.environ.get("FREELOID_FORGEJO_TOKEN") or os.environ.get("FORGEJO_TOKEN") or ""
    username = os.environ.get("FREELOID_FORGEJO_USER") or os.environ.get("FORGEJO_USER") or ""
    password = os.environ.get("FREELOID_FORGEJO_PASSWORD") or os.environ.get("FORGEJO_PASSWORD") or ""
    auth = ""
    if token:
        auth = f"token {token}"
    elif username and password:
        encoded = base64.b64encode(f"{username}:{password}".encode("utf-8")).decode("ascii")
        auth = f"Basic {encoded}"

    print(f"Release: {tag} in {args.repo} ({api_base})")
    for name, path in assets:
        print(f"  asset: {name} <- {path} ({path.stat().st_size} bytes)")
    if not args.upload:
        print("Dry run: pass --upload to create the release and upload assets.")
        return 0
    if not auth:
        raise SystemExit(
            "set FREELOID_FORGEJO_TOKEN/FORGEJO_TOKEN or "
            "FREELOID_FORGEJO_USER/FREELOID_FORGEJO_PASSWORD (FORGEJO_USER/FORGEJO_PASSWORD) for --upload"
        )

    status, existing = api_request("GET", f"{api_base}/repos/{args.repo}/releases/tags/{tag}", auth)
    if status == 200 and isinstance(existing, dict):
        release_id = int(existing["id"])
        print(f"Using existing release {tag} (id {release_id})")
    elif status == 404:
        release_payload = {
            "tag_name": tag,
            "target_commitish": "main",
            "name": f"Freeloid v{version}",
            "body": args.body,
            "draft": False,
            "prerelease": False,
        }
        status, created = api_request(
            "POST",
            f"{api_base}/repos/{args.repo}/releases",
            auth,
            json.dumps(release_payload).encode(),
            {"Content-Type": "application/json"},
        )
        if status not in (200, 201) or not isinstance(created, dict):
            raise SystemExit(f"could not create release {tag}: HTTP {status}: {created}")
        release_id = int(created["id"])
        print(f"Created release {tag} (id {release_id})")
    else:
        raise SystemExit(f"could not look up release {tag}: HTTP {status}: {existing}")

    status, release = api_request(
        "GET", f"{api_base}/repos/{args.repo}/releases/{release_id}", auth
    )
    if status != 200 or not isinstance(release, dict):
        raise SystemExit(f"could not read release {tag}: HTTP {status}: {release}")
    existing_assets = {
        str(asset.get("name"))
        for asset in (release.get("assets") or [])
        if isinstance(asset, dict)
    }
    for name, path in assets:
        if name in existing_assets:
            print(f"Asset already exists, skipping: {name}")
            continue
        upload_asset(api_base, args.repo, release_id, auth, name, path)
        print(f"Uploaded: {name}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except URLError as error:
        raise SystemExit(f"network error: {error}")
