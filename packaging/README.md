# Packaging

The manifests here install the binaries that `.github/workflows/release.yml` builds for a `v*` tag.

Their checksum is all zeros until a release exists, so a package manager refuses them rather than
installing something unverified. Each release attaches `skein-packaging.zip`, which holds the same
files with the real version and checksum. To update this folder, run:

```sh
python3 scripts/update_packaging.py 2.1.0 SHA256SUMS.txt
```

| Folder | Try it locally | Publish |
| :--- | :--- | :--- |
| `scoop/` | `scoop install .\packaging\scoop\skein.json` | Add it to a Scoop bucket |
| `winget/` | `winget install --manifest .\packaging\winget` | Pull request to `microsoft/winget-pkgs` |
| `choco/` | `choco pack` in the folder, then `choco install skein --source .` | `choco push` |
| `npx/` | `npx ./packaging/npx --version` | `npm publish --access public` in the folder |

Nothing is published to these registries automatically.
