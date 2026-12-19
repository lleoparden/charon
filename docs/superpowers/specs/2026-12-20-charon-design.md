# Charon — design

## Intent
People with a small C: drive run out of space because programs install into
`C:\Program Files`. Charon moves a program's folder to another drive and leaves
an NTFS junction at the old path, so Windows, shortcuts, the uninstaller and
updaters keep working while the bytes live elsewhere. Epic Games has no "move
game" option, so Charon also lists Epic games by name.

## Goals
- List folders in `C:\Program Files` and `C:\Program Files (x86)` with sizes, biggest first.
- List Epic Games games (from the launcher's manifests, including `Pending`) on any drive.
- Move one item to a chosen drive (`<Drive>:\Charon\<name>`), leaving a junction.
- "Moved" list with **Move back** for each item.
- Never lose data: original is deleted only after the copy is verified; any failure rolls back.

## Non-goals
Store apps (`WindowsApps`), AppData, arbitrary folders, batch moves, editing the registry.

## Anti-goals
- Any path where a failed move leaves the app missing from both drives.
- Following junctions/symlinks inside the app folder while deleting (could delete data outside it).
- Touching system folders (`Windows`, `WindowsApps`, `Common Files`, `ModifiableWindowsApps`, `Windows *` under Program Files).

## Constraints
- Windows 10/11, x64. Single portable `.exe`, requires admin (manifest `requireAdministrator`).
- Rust stable. UI: GPUI + gpui-component (same family as Argus), Mica backdrop, Fluent style.
- Fortnite at `D:\EPIC GAMES\Fortnite` and real `C:\Program Files` are never written during development.

## Approaches considered
1. **Move + junction** (picked). App keeps its path; no registry edits; trivial undo.
2. Move + rewrite registry/shortcuts. Fragile; breaks services, updaters, COM registrations.
3. Ask the installer to reinstall elsewhere. Not automatable across vendors.

## Move algorithm (engine)
1. Validate: source is a real directory (not already a junction), not a system folder,
   destination drive ≠ source drive, destination path does not exist, free space ≥ size + margin.
2. Busy check: refuse if any running process's image path is inside the source.
3. Copy tree to `<dest>.charon-partial` (files, dirs, timestamps, read-only attrs; nested reparse points
   recreated as links, not followed).
4. Verify: same file count and total bytes, and each file's size matches.
5. Rename `<dest>.charon-partial` → `<dest>`.
6. Rename source → `<source>.charon-old` (same volume, atomic; fails fast if something holds a lock).
7. Create junction at `<source>` → `<dest>`. On failure: rename `.charon-old` back, delete dest copy.
8. Delete `<source>.charon-old` without following reparse points.
9. Record the move in `%ProgramData%\Charon\moves.json`.

Move back is the same algorithm in reverse: remove the junction (only the link), copy back, verify, delete the copy.
A startup recovery pass finds leftover `.charon-old` / `.charon-partial` folders and resolves them safely.

## Builder's calls
Layout, crate choices beyond GPUI, exact wording, progress UI, logging.
