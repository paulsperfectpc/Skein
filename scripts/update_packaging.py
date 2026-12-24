#!/usr/bin/env python3
"""Writes a release's version and checksums into packaging/.

Usage: update_packaging.py <version> <SHA256SUMS.txt> [packaging-folder]

The committed manifests carry an all-zero checksum until a release exists, so package managers
refuse them instead of installing something unverified.
"""

import re
import sys
from pathlib import Path


def main(version: str, sums_file: str, folder: str = "") -> None:
    version = version.removeprefix("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?", version):
        sys.exit(f"not a version: {version}")
    sums = {}
    for line in Path(sums_file).read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        sums[name.lstrip("*")] = digest
    windows = sums["skein-windows-x64.zip"]

    root = Path(folder) if folder else Path(__file__).resolve().parent.parent / "packaging"
    release_url = r"(releases/download/v)[^/]+(/)"
    edits = {
        "scoop/skein.json": [
            (r'("version": ")[^"]+', version),
            (release_url, version),
            (r'("hash": ")[0-9a-f]{64}', windows),
        ],
        "choco/skein.nuspec": [(r"(<version>)[^<]+", version)],
        "choco/tools/chocolateyinstall.ps1": [
            (release_url, version),
            (r"(checksum64\s+= ')[0-9a-f]{64}", windows),
        ],
        "winget/paulsperfectpc.Skein.yaml": [(r"(PackageVersion: ).+", version)],
        "winget/paulsperfectpc.Skein.locale.en-US.yaml": [(r"(PackageVersion: ).+", version)],
        "winget/paulsperfectpc.Skein.installer.yaml": [
            (r"(PackageVersion: ).+", version),
            (release_url, version),
            (r"(InstallerSha256: )[0-9A-Fa-f]{64}", windows.upper()),
        ],
        "npx/package.json": [(r'("version": ")[^"]+', version)],
    }
    for name, rules in edits.items():
        path = root / name
        text = path.read_text()
        for pattern, value in rules:
            text, count = re.subn(
                pattern, lambda m: m[1] + value + (m[2] if m.re.groups > 1 else ""), text, count=1
            )
            if count != 1:
                sys.exit(f"{name}: nothing matches {pattern}")
        path.write_text(text)
    print(f"packaging/ now points at v{version}")


if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    main(*sys.argv[1:])
