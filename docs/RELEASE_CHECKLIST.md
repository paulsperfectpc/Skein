# Release checklist

*Applies from version 3.3.0 on, checked January 2, 2027.*

For the people who publish Skein. **No release goes out until every box is ticked.** A box that cannot be ticked is written into the release note under what is known not to work.

## The program

- [ ] The version is the same in `Cargo.toml`, in the title of `README.md`, and in the example for `/healthz` in `CONTRACTS.md`.
- [ ] `cargo test --workspace` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean.
- [ ] In `web/`: `npm test` and `npm run build` pass.
- [ ] Everything that worked in 1.0.0, 2.0.0 and 2.1.0 still works.

## The documents

- [ ] **Command reference and settings reference.** `cargo test -p skein-cli --test docs_reference` passes. If it fails, write both again with `SKEIN_DOCS_WRITE=1 cargo test -p skein-cli --test docs_reference`, read what changed, and name new commands and settings in the hand-written parts of [`COMMANDS.md`](./COMMANDS.md) and [`SETTINGS.md`](./SETTINGS.md).
- [ ] **Release note.** `docs/RELEASE_<version>.md` says in plain words what is new, what was repaired and how to update.
- [ ] **What's new.** [`WHATS_NEW.md`](./WHATS_NEW.md) has a part for this release, at the top.
- [ ] **Coverage table.** Every feature that is new or changed has a line that names the guide, the page of the website and the release note where it is described. A feature without a guide is a gap, and gaps are closed before the release.
- [ ] **Guides.** Each guide in [`docs/README.md`](./README.md) was read against the new version. Every step still gives what the guide says you should see.
- [ ] **"Applies to version".** The line under the title of every technical document names the new version and the day it was checked.
- [ ] **Which AI tools work.** The table in `README.md` and the one on the website say the same: which app joins, and the one step for it. What cannot connect says so, and names what to use instead.
- [ ] **Names.** New text says Skein Server, Skein Connect and Brain. Commands, settings and file names keep their words.
- [ ] **Links.** No link between the documents is broken, and every document under `docs/` can be reached from `docs/README.md`. The same test run checks both: `cargo test -p skein-cli --test docs_reference`. It does not open addresses on the internet, so read the list of outside addresses once by hand.
- [ ] No key, setup code, personal address or home network address is in any file.

## The website

- [ ] The version and the size of each download on the downloads page match the release.
- [ ] Every page that names a number, a limit or an AI app was checked against the new version.
- [ ] `llms.txt` and `llms-full.txt` are up to date, and the build checks pass.
- [ ] The docs page of the website links to every guide.
- [ ] Each changed page type was looked at in 390, 820 and 1280 pixels width, light and dark.

## After the release

- [ ] The install line on a clean computer ends with the new version: `skein --version`.
- [ ] `skein up`, the setup in the browser, `skein setup` and `skein check` work on that computer.
- [ ] An update from the version before keeps chats, memory, files and settings.
