"""Version, build, and publish a Windows and Android Music Player release."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib
from urllib.parse import quote
import zipfile


ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"
VERSION_FILES = [ROOT / name for name in ("Cargo.toml", "Cargo.lock", "README.md")]
DOWNLOAD_LINK = re.compile(
    r"(releases/download/plugins-v)\d+\.\d+\.\d+"
    r"(/MusicPlayer-[^\s/]+-)\d+\.\d+\.\d+(\.(?:exe|zip|apk)\))"
)


def run(*args, capture=False, env=None):
    return subprocess.run(args, cwd=ROOT, env=env, check=True, capture_output=capture,
                          text=True, encoding="utf-8").stdout


def next_version(version, bump):
    parts = list(map(int, version.split(".")))
    index = ("major", "minor", "patch").index(bump)
    parts[index:] = [parts[index] + 1] + [0] * (2 - index)
    return ".".join(map(str, parts))


def commit_version(old, new):
    originals = {path: path.read_bytes() for path in VERSION_FILES}
    manifest, _, readme = VERSION_FILES
    try:
        text = originals[manifest].decode("utf-8")
        text, count = re.subn(rf'(?m)^version = "{re.escape(old)}"(?=\r?$)', f'version = "{new}"', text)
        if count != 1:
            raise RuntimeError("Expected one workspace version in Cargo.toml.")
        manifest.write_bytes(text.encode("utf-8"))
        text = originals[readme].decode("utf-8")
        text = DOWNLOAD_LINK.sub(rf"\g<1>{new}\g<2>{new}\g<3>", text)
        readme.write_bytes(text.encode("utf-8"))
        run("cargo", "update", "--workspace")
        run("git", "diff", "--check")
        run("git", "commit", "-m", f"Release {new}", "--", *(p.name for p in VERSION_FILES))
    except (OSError, RuntimeError, subprocess.CalledProcessError):
        for path, original in originals.items():
            path.write_bytes(original)
        raise


def token_from_git():
    token = os.getenv("GH_TOKEN") or os.getenv("GITHUB_TOKEN")
    if token:
        return token
    env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "GCM_INTERACTIVE": "never"}
    result = subprocess.run(
        ["git", "-c", "credential.interactive=false", "credential", "fill"], cwd=ROOT,
        input="protocol=https\nhost=github.com\n\n", env=env, capture_output=True, text=True,
    )
    for line in result.stdout.splitlines():
        if line.startswith("password=") and result.returncode == 0:
            return line.removeprefix("password=")
    raise RuntimeError("Sign in to GitHub with Git Credential Manager or set GH_TOKEN.")


class GitHub:
    def __init__(self, repo):
        self.repo = repo
        self.token = token_from_git()

    def request(self, method, route, fields=None, asset=None, allow_missing=False):
        host = "uploads.github.com" if asset else "api.github.com"
        connection = http.client.HTTPSConnection(host, timeout=300)
        headers = {"Authorization": f"Bearer {self.token}", "Accept": "application/vnd.github+json",
                   "User-Agent": "music-app-release", "X-GitHub-Api-Version": "2022-11-28"}
        address = f"/repos/{self.repo}{route}"
        try:
            if asset:
                media_types = {".json": "application/json", ".zip": "application/zip",
                               ".apk": "application/vnd.android.package-archive"}
                headers.update({"Content-Type": media_types.get(asset.suffix, "application/octet-stream"),
                                "Content-Length": str(asset.stat().st_size)})
                with asset.open("rb") as file:
                    connection.request(method, address, file, headers)
            else:
                body = None if fields is None else json.dumps(fields).encode("utf-8")
                if body is not None:
                    headers["Content-Type"] = "application/json"
                connection.request(method, address, body, headers)
            response = connection.getresponse()
            body = response.read()
            if response.status == 404 and allow_missing:
                return None
            if not 200 <= response.status < 300:
                raise RuntimeError(f"GitHub {method} {route} returned HTTP {response.status}: "
                                   f"{body.decode('utf-8', errors='replace')[:500]}")
            return json.loads(body) if body else None
        finally:
            connection.close()


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def release_assets(version, catalog, directory):
    windows = f"MusicPlayer-windows-x64-{version}"
    android = f"MusicPlayer-android-arm64-v8a-{version}.apk"
    plugins = json.loads(catalog.read_text(encoding="utf-8"))["plugins"]
    assets = [directory / (windows + ext) for ext in (".exe", ".zip")]
    assets += [directory / android, catalog]
    ids = [plugin["id"] for plugin in plugins]
    if not ids or len(ids) != len(set(ids)) or not all(re.fullmatch(r"[a-z0-9._-]+", id) for id in ids):
        raise RuntimeError("Invalid plugin catalog.")
    assets += [directory / f"{id}.ypm.zip" for id in ids]
    return assets, plugins


def prepare_assets(version, repo, commit):
    directory = ROOT / "build" / "release" / version
    receipt = directory / "sha256.json"
    if receipt.is_file():
        saved = json.loads(receipt.read_bytes())
        if saved["commit"] != commit:
            raise RuntimeError(f"Staged files in {directory} belong to another commit.")
        assets, _ = release_assets(version, directory / "plugins.json", directory)
        if {path.name: digest(path) for path in assets} != saved["assets"]:
            raise RuntimeError(f"Staged files in {directory} changed after verification.")
        return assets

    powershell = shutil.which("pwsh") or shutil.which("powershell")
    if not powershell:
        raise RuntimeError("PowerShell is required to build the Windows release.")
    env = {**os.environ, "MUSIC_PLUGIN_RELEASE_BASE":
           f"https://github.com/{repo}/releases/download/plugins-v{version}"}
    run("cargo", "fmt", "--all", "--check")
    run("cargo", "clippy", "--workspace", "--all-targets", "--all-features", "--locked", "--", "-D", "warnings")
    test_env = {**env, "CARGO_TARGET_DIR": str(directory / "tests"),
                "CARGO_BUILD_BUILD_DIR": str(ROOT / "target")}
    run("cargo", "test", "--workspace", "--all-features", "--locked", env=test_env)
    run(powershell, "-NoProfile", "-NonInteractive", "-File", str(ROOT / "scripts/build-windows.ps1"),
        "-OutputName", f"MusicPlayer-windows-x64-{version}", env=env)
    run(sys.executable, str(ROOT / "scripts/build-android.py"))
    original, plugins = release_assets(version, DIST / "plugins.json", DIST)
    directory.mkdir(parents=True, exist_ok=True)
    for path in original:
        source = DIST / "android" / path.name if path.suffix == ".apk" else path
        shutil.copyfile(source, directory / path.name)
        if path.suffix != ".json":
            with zipfile.ZipFile(directory / path.name) as archive:
                if archive.testzip() is not None:
                    raise RuntimeError(f"Invalid archive {path.name}.")

    assets = [directory / path.name for path in original]
    hashes = {path.name: digest(path) for path in assets}
    for plugin in plugins:
        package = f"{plugin['id']}.ypm.zip"
        url = f"{env['MUSIC_PLUGIN_RELEASE_BASE']}/{package}"
        if hashes[package] != plugin["sha256"] or plugin["url"] != url:
            raise RuntimeError(f"Plugin catalog does not match {package}.")
    pending = receipt.with_suffix(".tmp")
    pending.write_text(json.dumps({"commit": commit, "assets": hashes}, indent=2), encoding="utf-8")
    pending.replace(receipt)
    return assets


def tagged_commit(api, tag):
    ref = api.request("GET", f"/git/ref/tags/{tag}", allow_missing=True)
    if ref is None:
        return None
    target = ref["object"]
    if target["type"] == "tag":
        target = api.request("GET", f"/git/tags/{target['sha']}")["object"]
    return target["sha"] if target["type"] == "commit" else ""


def publish(api, version, tag, commit, assets, notes):
    if tagged_commit(api, tag) not in (None, commit):
        raise RuntimeError(f"Tag {tag} points to a different commit.")
    # The plugin publishing workflow listens for tag pushes. Attach every file to a draft first.
    releases = api.request("GET", "/releases?per_page=100")
    release = next((entry for entry in releases if entry["tag_name"] == tag), None)
    if release is None:
        fields = {"tag_name": tag, "target_commitish": commit, "name": f"Music Player {version}",
                  "draft": True, "prerelease": False}
        if notes is not None:
            fields["body"] = notes
        else:
            fields["generate_release_notes"] = True
        release = api.request("POST", "/releases", fields)
    if release["target_commitish"] != commit or release["prerelease"]:
        raise RuntimeError(f"Release {tag} belongs to a different commit or release type.")
    route = f"/releases/{release['id']}"
    existing = {asset["name"]: asset for asset in release["assets"]}
    expected = {asset.name for asset in assets}
    if set(existing) - expected:
        raise RuntimeError(f"Release {tag} contains unexpected attachments.")
    for path in assets:
        remote = existing.get(path.name)
        if release["draft"]:
            if remote and remote["state"] == "starter":
                api.request("DELETE", f"/releases/assets/{remote['id']}")
                remote = None
            if remote is None:
                remote = api.request("POST", f"{route}/assets?name={quote(path.name)}", asset=path)
        if (not remote or remote["state"] != "uploaded" or remote["size"] != path.stat().st_size
                or remote["digest"] != f"sha256:{digest(path)}"):
            raise RuntimeError(f"GitHub attachment does not match {path.name}.")
        print(f"Verified {path.name}", flush=True)
    release = api.request("GET", route)
    if {asset["name"] for asset in release["assets"]} != expected:
        raise RuntimeError(f"GitHub attachment list changed for {tag}.")
    if release["draft"]:
        release = api.request("PATCH", route, {"draft": False, "make_latest": "true"})
    latest = api.request("GET", "/releases/latest")
    if release["draft"] or latest["id"] != release["id"] or tagged_commit(api, tag) != commit:
        raise RuntimeError(f"Could not verify {tag} as the latest release of {commit}.")
    print(release["html_url"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bump", choices=["patch", "minor", "major"], default="patch")
    parser.add_argument("--notes-file", type=Path, help="Markdown description for the new GitHub release")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dry-run", action="store_true", help="print the next version and tag without changing files")
    mode.add_argument("--resume", action="store_true", help="continue the release from its existing version commit")
    args = parser.parse_args()
    old = tomllib.loads(VERSION_FILES[0].read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    version = old if args.resume else next_version(old, args.bump)
    tag = f"plugins-v{version}"
    if args.dry_run:
        print(f"{old} -> {version} ({tag})")
        return
    if os.name != "nt":
        parser.error("Run this script on Windows with the Windows and Android release toolchains.")
    branch = run("git", "branch", "--show-current", capture=True).strip()
    if branch != "main" or run("git", "status", "--porcelain", capture=True):
        parser.error("Run from a clean main branch.")
    url = run("git", "remote", "get-url", "--push", "origin", capture=True).strip()
    remote = re.fullmatch(r"(?:git@github\.com:|ssh://git@github\.com/|https://github\.com/)([\w.-]+/[\w.-]+?)(?:\.git)?", url)
    if not remote:
        parser.error("The origin push remote must be a GitHub repository.")
    repo = remote.group(1)
    notes = args.notes_file.read_text(encoding="utf-8-sig") if args.notes_file else None
    api = GitHub(repo)
    if args.resume:
        if run("git", "log", "-1", "--format=%s", capture=True).strip() != f"Release {version}":
            parser.error(f"HEAD must be the script's Release {version} version commit.")
    else:
        if api.request("GET", f"/git/ref/tags/{tag}", allow_missing=True):
            parser.error(f"Tag {tag} already exists on GitHub.")
        commit_version(old, version)
    commit = run("git", "rev-parse", "HEAD", capture=True).strip()
    print(f"Preparing {tag} from {commit}", flush=True)
    assets = prepare_assets(version, repo, commit)
    if run("git", "rev-parse", "HEAD", capture=True).strip() != commit or run("git", "status", "--porcelain", capture=True):
        raise RuntimeError("Repository changed during the release build.")
    run("git", "push", "origin", f"{commit}:refs/heads/main")
    publish(api, version, tag, commit, assets, notes)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
