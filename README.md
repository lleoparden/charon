# Charon

**Move programs off your full C: drive. They keep working.**

Charon moves a program's folder from `C:\Program Files` to another drive and leaves a
link (an NTFS junction) at the old place. Windows, shortcuts, updaters and uninstallers
still use the old path, and the link sends them to the new drive. The space is freed on C:.

It also moves **Epic Games** games, which the Epic launcher can't do by itself.

![Charon](docs/screenshot.png)

## Use it

1. Download `charon.exe` from Releases and run it. Windows asks for admin rights,
   which Charon needs to change Program Files.
2. Pick a drive under **Move to**.
3. Press **Move** next to a program. Close that program first.
4. To undo, open **Moved** and press **Move back**.

## How a move works

1. Checks: the target drive has room, the program isn't running, and the folder contains no links.
2. Copies everything to `<Drive>:\Charon\<original path>` and checks every file and size.
3. Swaps the original folder for a junction pointing to the copy.
4. Deletes the original.

If anything fails before step 4, Charon puts everything back. Each step is logged in
`%ProgramData%\Charon\state.json`. If the PC loses power mid-move, Charon finishes or
undoes the move the next time it starts.

## What it won't touch

- Windows' own folders, `Common Files`, `WindowsApps` (Store apps: use Settings › Apps › Move).
- `Program Files (x86)\Microsoft` (Edge and WebView2, which many apps depend on) and Microsoft Office.
- Folders containing links to other places.

Folders from driver makers (NVIDIA, Intel, AMD, …) can be moved, but Charon warns you first.

## Good to know

- Keep the target drive connected. A program on an unplugged drive won't start until the drive is back.
- Close the Epic Games Launcher (tray icon too) before moving a game.

## Build

```powershell
cargo build --release          # target\release\charon.exe
cargo test -p charon-core      # engine tests
```

Needs Rust 1.100+ and the MSVC build tools. The UI uses [GPUI Kit](https://gpui-kit.com).

To try it safely without admin rights, set `CHARON_TEST_ROOT` to a folder of dummy apps.
Charon then lists only that folder, instead of Program Files.

## License

MIT
