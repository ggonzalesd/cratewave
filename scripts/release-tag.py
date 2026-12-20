import re
import subprocess
import sys
import tomllib
from pathlib import Path


MANIFEST = Path("crates/music/Cargo.toml")
STABLE_VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")


def package_version(manifest: str) -> str:
    return tomllib.loads(manifest)["package"]["version"]


def version_parts(version: str) -> tuple[int, ...]:
    match = STABLE_VERSION.fullmatch(version)
    if match is None:
        sys.exit(f"Expected a stable Cargo version (major.minor.patch), got {version}.")
    return tuple(map(int, match.groups()))


def main(base_sha: str, requested_tag: str) -> None:
    current = package_version(MANIFEST.read_text(encoding="utf-8"))
    tag = f"v{current}"
    if requested_tag:
        version_parts(current)
        if requested_tag != tag:
            sys.exit(f"Tag {requested_tag} does not match the Cargo version {current}.")
        print(tag)
    elif base_sha and base_sha != "0" * 40:
        previous = package_version(
            subprocess.check_output(["git", "show", f"{base_sha}:{MANIFEST}"], text=True)
        )
        if current == previous:
            return
        if version_parts(current) <= version_parts(previous):
            sys.exit(f"A release must advance the Cargo version ({previous} → {current}).")
        print(tag)


if __name__ == "__main__":
    main(*sys.argv[1:])
