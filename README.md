# Charon

**An all-in-one tool for a full C: drive, and for keeping Windows tidy.**

Charon moves programs off C: without breaking them, shows what fills your drives,
removes programs completely, cleans junk, and checks how your PC is doing.

![Charon](docs/screenshot.png)

## Tools

| Storage | |
|---|---|
| **Programs / Epic Games** | Move a program or an Epic game to another drive. A link stays at the old place, so everything keeps working. |
| **Moved** | Move something back to C:, or on to another drive (the one link is re-pointed, never chained). |
| **Disk Analyzer** | WizTree-style scan: folders by size, a treemap, the biggest files, space per file type. Send things to the Recycle Bin. |
| **Duplicates** | Finds identical files by content (not name). Keeps at least one copy. |
| **Cleanup** | Temp files, Windows Update downloads, crash dumps, browser/shader/developer caches, the Recycle Bin, the hibernation file and old Windows update files. |

| Apps | |
|---|---|
| **Uninstaller** | Runs the program's own uninstaller, then finds the folders, shortcuts and registry entries it left behind. |
| **Startup** | Turn programs that start with Windows on or off (the same switch Task Manager uses). |
| **Updates** | Lists apps with newer versions (via winget) and updates one or all. |

| System | |
|---|---|
| **PC Health** | Live CPU and memory, disk health (SSD wear and temperature as admin), graphics, battery, and plain-language tips. |
| **Tweaks** | Reversible settings: file extensions, the classic right-click menu, no Start-menu ads or Bing results, taskbar options, privacy, power plan. |

## Use it

Download `charon.exe` from Releases and run it. Windows asks for admin rights, which
Charon needs to change Program Files.

## Safety

- **Moves** copy first, check every file, and only then delete the original. Any failure
  puts everything back. A move cut off by a crash is finished or undone on the next start
  (journal in `%ProgramData%\Charon\state.json`).
- **Deletes** (leftovers, duplicates, analyzer) go to the Recycle Bin. Registry keys are exported to
  `%ProgramData%\Charon\backups\*.reg` before removal. Leftovers match by exact name only, and never
  include generic names, shared registry branches or folders that hold another installed program.
- **Cleanup** deletes only the contents of known cache folders, skips links, files in use and
  temp files from the last day.
- Never touched: Windows' own folders, Program Files roots, `$`-system folders, Store apps.

## Build

```powershell
cargo build --release          # target\release\charon.exe
cargo test -p charon-core      # engine tests
```

Needs Rust 1.100+ and the MSVC build tools. The UI uses [GPUI Kit](https://gpui-kit.com).

`CHARON_TEST_ROOT=<folder>` runs Charon against dummy data: Programs lists only that folder, the
Uninstaller and Startup show only "Charon Dummy" entries, Cleanup and Tweaks use test targets,
and Updates can't install anything.

## License

MIT
