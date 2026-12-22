# Charon

**Free up your C: drive. Move programs to another drive without breaking them.**

[Website](https://lleoparden.github.io/charon/) ·
[Download](https://github.com/lleoparden/charon/releases/latest) ·
[Report a problem](https://github.com/lleoparden/charon/issues)

![Charon's Disk Analyzer](docs/app/analyzer.webp)

Charon moves a program's folder to another drive and leaves a link (an NTFS junction)
at the old place, so Windows, shortcuts, updaters and uninstallers keep working. Around
that it gathers the tools you reach for when C: is full: a disk analyzer, a complete
uninstaller, cleanup, duplicates, startup, app updates and installs, PC health and tweaks.

## Tools

| Storage | |
|---|---|
| **Programs / Epic Games** | Move a program, an Epic game or any big folder to another drive. |
| **Moved** | Move it back, or on to another drive. The one link is re-pointed, never chained. |
| **Disk Analyzer** | Folders by size, a treemap, the largest files and file types, with suggestions. Export to CSV. |
| **Duplicates** | Finds identical files by their contents. Always keeps at least one copy. |
| **File hash** | MD5, SHA-1, SHA-256 and SHA-512 of a file, checked against the checksum a download page gives. |
| **Cleanup** | Temp, Windows Update, crash dumps, browser, shader, developer and game-launcher caches, and more. Optional weekly run. |

| Apps | |
|---|---|
| **Uninstaller** | The app's own uninstaller, then the folders and registry entries it left behind. Store apps too. |
| **Startup** | Turn startup programs and logon tasks on or off. |
| **Updates** | Newer versions found by winget; update one or all, or ignore one. |
| **Install apps** | Ready-made sets (Essentials, Developer, Designer, Gamer, Student, Office worker), search all of winget, save your app list and install it on a new PC. |

| System | |
|---|---|
| **PC Health** | Live CPU and memory, top programs, disk health (NVMe data written, wear, temperature), graphics, battery, and a plain-language health check. |
| **Tweaks** | Reversible Windows settings and a one-click Debloat for ads, tracking and AI features (Copilot, Recall, Click to Do). |
| **Right-click menu** | Hide what programs added to Explorer's right-click menu, and bring it back any time. |

Optionally, Explorer's own right-click menu gets *Check hash with Charon* on files and *Move to another
drive with Charon* on folders. In Charon, right-click any file or folder for *Open file location* and *Copy path*. Ctrl+F searches the
page, Ctrl+1 to Ctrl+9 switch pages. Charon updates itself.

## Use it

Download [charon-setup.exe](https://github.com/lleoparden/charon/releases/latest/download/charon-setup.exe)
and run it. Charon is then in the Start menu: press Start and type "charon". Windows asks for admin
rights, which Charon needs to change Program Files.

It updates itself: once a day it looks for a new version, checks it against the release's SHA-256,
and uses it from the next start. Settings can turn that off. Uninstalling keeps your moved programs
working, and the record of them in `%ProgramData%\Charon`.

Prefer no installer? Each [release](https://github.com/lleoparden/charon/releases/latest) also has a
plain `charon.exe`, and lists the SHA-256 of both.

## Safety

- **Moves** copy first, compare every file with the original byte for byte, write the copy to disk,
  and only then delete the original. Windows permissions come along, so a program from Program Files
  stays read-only to other programs. Any failure puts everything back. A move cut off by a crash is finished or undone on the next start (journal in
  `%ProgramData%\Charon\state.json`).
- **Removals** (leftovers, duplicates, analyzer files) go to the Recycle Bin. Registry keys are
  exported to `%ProgramData%\Charon\backups\*.reg` first. Leftovers match by exact name only.
- **Cleanup** empties only known cache folders, and skips links, files in use and recent temp files.
- **Tweaks** change your user settings, or machine settings only as Windows policy values; every
  one can be switched back.
- **Running as admin**, Charon starts Windows' tools and loads its DLLs only from Windows' own folders,
  never from the folder it sits in.
- Windows' own folders and Program Files roots are never moved or deleted.

## Build

```powershell
cargo build --release          # target\release\charon.exe
cargo test --workspace         # engine and UI helper tests
iscc /DAppVersion=<version> installer\charon.iss   # the setup (Inno Setup 6)
```

Needs Rust 1.100+ and the MSVC build tools. The UI uses [GPUI Kit](https://gpui-kit.com), the
[Catppuccin](https://catppuccin.com) colours and the [Inter](https://rsms.me/inter/) font.

Set `CHARON_TEST_ROOT=<folder>` to run against dummy data: Programs lists only that folder, the
Uninstaller and Startup show only "Charon Dummy" entries, Cleanup and Tweaks use test targets,
and nothing can be installed, updated or removed from the real system.

## License

[MIT](LICENSE)
