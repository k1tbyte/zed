# Zed fork

A personal fork of [Zed](https://github.com/zed-industries/zed) on the `mine` branch. Upstream gets merged every few months, so this file lists what the fork adds on top.

Upstream base: `v1.33.0-pre`, merged 2026-12-10.

## Git

- Changelists in the Git Panel: named lists that changes can be dragged into or moved to from the context menu. They only appear with `git_panel.group_by: "status"`.
- Staged files have their own color in tabs and panels.
- Git Graph:
  - branches sidebar, dock panel mode, the `git_graph::Toggle` action, and a saved column layout
  - history editing on one or more commits: edit message, squash, drop, revert, cherry-pick, new branch from a commit, reset to a commit
  - a push tab that lists outgoing commits and files before pushing
  - per-branch fetch and an exclude toggle, remote branch delete, branch cleanup
  - Git history for the editor selection
  - cherry-pick or revert one file of a commit (also in the commit view)
- Update and checkout offer to stash or to merge/rebase. A rebase that hits conflicts is rolled back.
- Blame opens the commit filtered to the blamed file.
- The commit message prompt includes the branch name.

## Editor and project panel

- `editor::HungryBackspace`: when only whitespace precedes the cursor, one keystroke joins the line to the previous one.
- `auto_fold: ["imports"]` folds the import block when a file opens. Import blocks also get a fold toggle in the gutter.
- With `lsp_results_location: "picker"`, code lens locations open in the picker.
- Project panel: Scope to This Folder (remembered per project) and Stop Tracking.
- Less per-frame work in the editor gutter, the tab map and the git panels.

## Languages, tasks and extensions

- ReSharper as an opt-in C# language server: `languages.CSharp.language_servers: ["resharper"]`, configured on the C# settings page. It opens nested solutions, and its debugger worker adds a .NET debug adapter and a `dotnet` locator.
- Extensions can provide tasks. The bundled `launch-tasks` extension generates build, run, watch and test tasks for .NET and npm projects.
- Query overrides: `<config dir>/extension_overrides/<extension id>/languages/<language>/<query>.scm` is appended to the installed extension's query, so local additions survive extension updates.

## Secrets

- A secrets editor for sops files encrypted with age. It shows each file set as a matrix of keys by environment, unlocks passphrase-protected age keys and checks that every environment has the same keys. Settings: `sops.file_patterns`, `sops.age_key_file`.

## Build, releases and updates

- The WebRTC stack is not built, so calls and screen sharing do not work.
- The dev profile keeps only line tables, which keeps `target/` small.
- Releases come from `.github/workflows/fork_release.yml`. Pushing a tag `fork-v<version>-<n>` publishes an unsigned macOS (Apple silicon) dmg and a Windows installer. `<version>` must match `crates/zed/Cargo.toml`, and `<n>` counts builds of that version.
- Auto-update installs the latest release of this repository, not upstream's. It needs `"auto_update": true`.

## Merging upstream

- `.github/workflows` holds only `fork_release.yml`, because upstream's scheduled and CI workflows fill the fork's Actions with runs. A merge brings upstream's workflows back, so delete them again: `git ls-files .github/workflows | grep -v fork_release.yml | xargs git rm -q`.
- Keep `crates/zed/RELEASE_CHANNEL` at `stable`. Preview tags set it to `preview`, which builds Zed Preview with separate app data.
- For `Cargo.lock`, take upstream's version and run `cargo metadata` to add the fork's crates back.
- GPUI is a git dependency on `zed-industries/gpui`, so the fork cannot patch it in this repository.
- Upstream deletes code it considers unused, and the fork may still call it. The fork keeps `Branch::tracking_status`, `Upstream::stripped_ref_name` and `UpstreamTracking::is_gone` in `crates/git` for this reason.
- The Git Graph defaults to refs in the description column, so upstream tests that expect a separate Refs column need it turned on.
