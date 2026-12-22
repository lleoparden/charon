# Charon

**Free up your C: drive. Move programs to another drive without breaking them.**

[Website](https://lleoparden.github.io/charon/) ·
[Download](https://github.com/lleoparden/charon/releases/latest) ·
[Report a problem](https://github.com/lleoparden/charon/issues)

![Charon's Home page](docs/app/home.webp)

Charon moves a program's folder to another drive and leaves a link (an NTFS junction)
at the old place, so Windows, shortcuts, updaters and uninstallers keep working. Around
that it gathers the tools you reach for when C: is full: a disk analyzer, a complete
uninstaller, cleanup, duplicates, startup, app updates and installs, PC health and tweaks.

## What it does

| Make room | |
|---|---|
| **Move programs** | Finds programs on every drive and moves one, an Epic game or any big folder to another drive. Already moved things go back, or on to another drive, with one click. |
| **Clean up junk** | Temporary files, old Windows Update files, crash reports, browser, game and app caches. Optional weekly run. |
| **What's taking space** | Folders by size, a map of the drive, the largest files and file types, with suggestions. |
| **Duplicate files** | Finds identical files by their contents. Always keeps at least one copy. |

| Apps | |
|---|---|
| **Uninstall** | The app's own uninstaller, then the files and registry entries it left behind. Store apps too. |
| **Update** | Newer versions found by winget; update one or all, or skip one. |
| **Install** | Ready-made sets (Essentials, Developer, Designer, Gamer, Student, Office worker), search all of winget, save your app list and install it on a new PC. |
| **Startup apps** | Choose what opens by itself when Windows starts. |

| This PC | |
|---|---|
| **PC checkup** | What needs attention, processor and memory use, disk health (wear, temperature, data written), graphics, battery, and Windows repair tools. |
| **Windows options** | Turn off ads, tracking and AI features (Copilot, Recall, Click to Do), and hide what programs added to the right-click menu. Every switch goes back. |
| **Check a download** | Compares a file's MD5, SHA-1, SHA-256 or SHA-512 with the one its download page gives. |

Optionally, Explorer's own right-click menu gets *Check this download with Charon* on files and *Move to another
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
- **Clean up junk** empties only known cache folders, and skips links, files in use and recent temp files.
- **Windows options** change your user settings, or machine settings only as Windows policy values; every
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
Uninstall and Startup apps show only "Charon Dummy" entries, Clean up junk and Windows options use test targets,
and nothing can be installed, updated or removed from the real system.

## License

[MIT](LICENSE)
