# Charon overnight build - progress

Read this first after any break. Design: docs/superpowers/specs/2026-12-20-charon-design.md

## Hard safety rules (re-read every time)
- NEVER write/delete under `C:\Program Files*` or `D:\EPIC GAMES` (Fortnite, 60 GB). Read-only is fine.
- Test folders: `C:\CharonTest\` (source side) and `E:\CharonTest\` (dest side). Each test root has a
  `CHARON_TEST_MARKER` file; test cleanup refuses to delete a root without it.
- Engine deletes never follow junctions/symlinks.
- Repo: private GitHub `lleoparden/charon`. No attribution lines in commits.

## Steps
- [x] 1. Design doc, git init
- [x] 2. Workspace: `crates/charon-core` (engine, no UI) + `app` (GPUI). Spike GPUI build compiles & opens a Mica window.
- [x] 3. Core: scan Program Files (sizes), system-folder blocklist, drives + free space
- [x] 4. Core: move engine (copy, verify, rename, junction, delete-without-follow, rollback) + tests on temp dirs
- [x] 5. Core: move back, moves.json record, startup recovery + tests
- [x] 6. Core: busy-process check, Epic manifests (Manifests + Pending) + tests with fake manifests
- [x] 7. App: sidebar (Programs / Epic Games / Moved / About), lists, drive picker, progress, confirm dialogs
- [x] 8. Admin (UAC relaunch, since GPUI embeds its own manifest), icon, release build
- [x] 9. End-to-end test with dummy apps C:\CharonTest -> E:\Charon\... and back (real GUI clicks, release build too, locked-file rollback)
- [x] 10. README, push private repo, GitHub release with exe (https://github.com/lleoparden/charon/releases/tag/v0.1.0)
- [x] 11. Final report to user, delete cron job

## STATUS: v0.1.0 DONE (2026-12-20). User tested a real move + move back: worked.

## Phase 2 (user: "all in one tool, same workflow, keep adding until I stop you")
Rules: deletes go to Recycle Bin; registry keys exported to %ProgramData%\Charon\backups\*.reg before removal.
Test destructive features only on dummy data (C:\CharonTest, HKCU\...\Uninstall\CharonTest*).
- NOTE: user's REAL Jarvis is moved to E:\Charon\Program Files\Jarvis (real state in C:\ProgramData\Charon\state.json). Never touch.
  In tests check E:\Charon\CharonTest, not E:\Charon.
- [x] P1. Relocate a moved item to another drive (re-point the one junction, no chains) + recovery + tests
- [x] P2. Sidebar sections (Storage / Apps / Charon); new pages live in app/src/app/<page>.rs as `impl CharonApp` blocks
- [x] P3. Disk analyzer: C: 1.2M files in ~5 s (non-admin). GUI tested (tree, treemap drill-down, largest files, types)
- [x] P4. Uninstaller: GUI-tested on "Charon Dummy App" (scratchpad\make-dummy-install.ps1). Test mode lists only "Charon Dummy*" apps.
- [x] P5. Cleanup: GUI-tested on C:\CharonTest\Caches (test mode uses cleanup::test_targets). Real PC: ~32 GB (shaders 21.8 GB)
- [x] P6. Health: GUI-checked. WMI temps/wear need admin.
- [x] P7. Startup manager: GUI-tested toggle on HKCU "Charon Dummy Startup" (removed after). Test mode lists only "Charon Dummy*".
- [x] P8. Cleanup extras: hibernation file (6.2 GB here) + DISM component cleanup (admin, never run in tests). Windows.old skipped (TrustedInstaller-owned).
- [x] P9. Updates page: winget table parsed by column position (any language). Test mode disables Update buttons.
- [x] P10. Tweaks page: 11 HKCU tweaks + power plan. Test mode uses HKCU\Software\CharonTestTweaks.
- [x] P11. Analyzer Recycle (analyzer::can_delete guard, GUI-tested on C:\CharonTest\DeleteMe) + Duplicates page (blake3, hard links ignored, GUI-tested on C:\CharonTest\Dupes)
- [x] v0.2.0 released (https://github.com/lleoparden/charon/releases/tag/v0.2.0)
- [x] P12 (GUI-tested; End task + Repair locked in test mode). Health extras: top processes (+End task w/ confirm), Copy PC specs, Repair tools (sfc, DISM RestoreHealth, flush DNS)
- [x] P13 (Store removal itself untested: no dummy AppX). Uninstaller: sort by name/size/date; Store apps tab (Get-AppxPackage / Remove-AppxPackage, current user)
- [x] P14. Settings: theme light/dark/system
- [x] v0.3.0 released
- [x] P15 (GUI-tested on C:\CharonTest\Models). Move ANY folder (picker on Programs page + "Move to other drive" in analyzer tree), guard scan::can_move. User's C: is mostly Users (ollama ~60 GB, docker 22 GB).
- [x] P16. Programs list also includes %LOCALAPPDATA%\Programs (per-user installs)
- [x] P17. Moved page: Fix link + Forget for broken records (GUI-tested)
- [-] P18. SKIPPED: user folders are small here (Videos 3 GB). Big stuff is .ollama 93 GB, AppData\Local 134 GB (Docker 24, NVIDIA DXCache 23, WSL 5).
- [-] WSL mover SKIPPED: `wsl --manage X --move` (non-admin) moved the vhdx but left the registry pointing at C: (E_ACCESSDENIED).
  Test distro cleaned up. Needs `wsl --shutdown` first too. Tip text instead.
- [x] uv cache added to developer caches.
- [x] P20 (v0.4.0 released). Analyzer "Suggestions" tab: known big movable/cleanable folders + tips (Docker, WSL, Steam)
- [ ] P19+. Keep researching

## Notes / log
- Rust updated 1.99 -> 1.100.1 (gpui-macros needs it).
- Core: 23 tests pass (cargo test -p charon-core --target-dir target\core).
- DON'T edit source files via PowerShell Get-Content/Set-Content (PS 5.1 mangles UTF-8). Use Edit/Write tools or bash sed.
- GUI E2E passed (2026-12-20 ~01:30): CHARON_TEST_ROOT="C:\CharonTest\Program Files" -> moved Dummy App + Dummy Game (fake Epic manifest
  in C:\CharonTest\EpicManifests) to E:\Charon\... and back via real clicks. Helpers in scratchpad: shot.ps1, click.ps1, make-fixtures.ps1.
- Mica: Root + dialogs both paint tokens.background, so transparent bg would make dialogs see-through. Kept opaque.
- Blocked "Microsoft" (Edge/WebView2) and "Microsoft Office"; driver vendors get a caution line in the confirm dialog.

- LESSON: never Remove-Item -Recurse a test folder that may be a junction (PS 5.1). Check LinkType or use Charon's own Move back.
- [x] P21. Startup: Task Scheduler logon/boot tasks (non-Microsoft) with on/off (GUI-tested on 'Charon Dummy Task', removed after).
- [x] P22 (GUI-tested). Analyzer: 'grew since last scan' per folder (save top-level sizes per drive in %ProgramData%\Charon\scans)
- [ ] P23. Ideas: batch uninstall (quiet uninstall strings), CPU temps as admin, CLI mode for scheduled cleanup
- [x] P24. Weekly automatic cleanup: charon.exe --auto-clean (safe default-on folder targets only, log in ProgramData\Charon\autoclean.log) + Settings switch creating Task 'Charon weekly cleanup' (GUI-tested, removed after).
- [x] P25. Batch uninstall: tick programs, uninstallers run one after another, one combined leftover review (GUI-tested with 2 dummy apps, scratchpad\make-dummy-named.ps1).
- [x] P26. Empty publisher registry key removed after leftovers; Cleanup 'Old downloads' (90+ days, Recycle Bin, never automatic).
- [ ] P27 ideas: CPU temps need a driver (skip); maybe 'Restore point before big changes' (Checkpoint-Computer, admin); export Moved list; Ctrl+F search in Analyzer.
- [x] P27a. Repair: Create a restore point (Checkpoint-Computer, admin; never run in tests).
- [x] P27b. Analyzer Largest files: name filter (GUI-tested).
- [x] P28. Uninstaller measures install folders when the registry has no size (sort by size is right now).
- [x] P29. Health: restart pending / many startup programs / big Recycle Bin. Cleanup: Empty folders. Tweaks: Game Mode, mouse accel, Sticky Keys, clock seconds. v0.8.0.
- [x] P30. Moved: freed-space summary. Duplicates: Keep newest (GUI-tested).
- [x] P31. Cleanup: App caches (Discord/Spotify/Teams/Slack/VS Code/Steam web) 1.6 GB here; Driver installer leftovers (C:\AMD, C:\NVIDIA, NVIDIA Downloader) 323 MB here. Both off by default.
- [x] P32. Show in Explorer buttons: Uninstaller (install folder), Startup (program file).
- [x] P33. Tweaks: Start Recommended tips, Copilot button, Task View button.
- [x] P34. Settings: Open Charon's records / Open registry backups buttons.
- [x] P35. Programs filter, Updates ignore list (%APPDATA%\Charon\ignored-updates.txt), Windows log files cleanup (admin), Largest files CSV export, trash hidden for protected files in Largest files.
- [x] P36. Health top programs: Memory/CPU switch (GUI-tested). v0.11.0 released before it.
- [x] P37. Largest files: tick several + 'Move N to Recycle Bin' (built; GUI batch path not clicked - picker automation failed; reuses tested recycle + forget_file).
- [x] P38. Settings: 'Last run ... freed X' for the weekly cleanup (GUI-tested; test log removed).
- [x] P39. Store apps: one-click 'Remove the N often-unused apps' (locked in test mode; real removal untested).
- [x] P40. Tweaks: 'Turn all off' (GUI-tested on test tweaks).
- [x] P41. File type click -> Largest files filter; Store apps search; Cleanup 'Show folders' per category (all GUI-tested).
- [x] P42. Install apps page: 45 winget apps in groups, 6 ready-made sets (Essentials/Developer/Designer/Gamer/Student/Office worker), already-installed detection; Settings moved under System. GUI-tested in test mode; real install not run.
- [x] P43. Disks: firmware, RPM, hottest temp, power cycles, uncorrected errors (WMI, admin) + NVMe health log via IOCTL (data written/read, unsafe shutdowns; works without admin). fmt_size shows TB from 10 TB.
- [x] P44. Debloat: 8 new tweaks (telemetry, activity history, Recall, feedback, auto-installed apps, Settings ads, Widgets, Copilot); HKLM only as Software\Policies values (test-enforced); one-click 'Debloat' turns on all ad + privacy tweaks (GUI-tested on test tweaks).
- [x] P45. Install apps: search all of winget (Enter), Install per result (id validated: Publisher.Name chars only). GUI-tested search; install locked in test mode.
- [x] P46. Install apps: 'Save my app list' (winget export, winget source) + 'Install from a list' (reads Charon/winget export JSON, ids validated, Store skipped). Unit-tested parser; GUI not clicked (user was using the PC).
- [x] P47. Cleanup: Game launcher caches (Epic webcache*, Battle.net, Ubisoft http caches). Safety test passes.
- [x] P48. Right-click menu (Open file location / Copy path) on Programs, Epic, Moved (dest), Analyzer tree + largest files, Duplicates, Startup (if exe exists), Uninstaller (if install folder). Built; GUI not clicked (user active).
- [x] P49. Self-update from GitHub releases (daily check, banner, Settings section, SHA-256 from release notes verified, swap running exe, restart); single instance (second launch focuses the open window). Repo is private -> API 404 until public or other host.
- [x] P50. Window size/place remembered (checked: window.txt written); Start menu / Desktop shortcut switches in Settings (unit-tested create/remove).
- [x] U1. UX: shared empty states (Moved w/ 'See programs', no-match filter, Uninstaller, Duplicates, Updates, Install search); Settings in cards; clearer shortcut labels; 'Clean' without '0 KB'. CHARON_PAGE test switch for click-free screenshots.
- [x] U2. UX: equal-height PC Health cards; empty states for Disk Analyzer start, Duplicates start, Startup (and no-match); 'Files over 1/10/100 MB' label.
- [x] U3. (ui-ux-pro-max guidance) Toasts: Copy path, shortcuts, short job results (no dialog to dismiss); Ignore update -> toast with Undo instead of silent; verified all icon buttons have tooltips; light theme checked. GUI-tested cleanup toast.
- [x] U4. Keyboard shortcuts (Ctrl+F, Ctrl+1..9, Ctrl+,) + Keyboard card in Settings. GUI-tested with real key presses.
- [x] U5. Job card: percent + 'about X left' (or 'X so far'), Cancel -> 'Stopping…' with tooltip, long titles truncate. Unit-tested text; live card not screenshotted (user returned). testback example moves test-store records back without GUI.
