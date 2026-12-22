# Installs, updates and removes Charon for real. Meant for a throwaway machine (CI), not your own PC.
param([string]$Setup = "target\setup\charon-setup.exe", [string]$Version)
if (-not $env:CI) { throw "This really installs and uninstalls Charon. It only runs in CI." }
$ErrorActionPreference = 'Stop'
function Check($what, $ok) { if ($ok) { "ok    $what" } else { throw "FAILED: $what" } }
function Run($exe, $list) { $p = Start-Process $exe $list -Wait -PassThru; Check "$(Split-Path $exe -Leaf) $list exits 0 (got $($p.ExitCode))" ($p.ExitCode -eq 0) }
$dir = "$env:ProgramFiles\Charon"; $exe = "$dir\charon.exe"
$lnk = "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Charon.lnk"
$own = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Charon.lnk"
$key = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7C1B5E0A-3F0D-4E57-9B1C-5D0C4A9E2F61}_is1"
$menu = 'HKCU:\Software\Classes\Directory\shell\CharonMove'
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

# What an earlier, uninstalled Charon could have left: its own Start menu entry, Explorer menu, moved programs' record.
Set-Content $own 'x'
foreach ($c in 'Directory\shell\CharonMove', '*\shell\CharonHash') { [void][Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Software\Classes\$c\command") }
New-Item -ItemType Directory -Force "$env:ProgramData\Charon" | Out-Null
Set-Content "$env:ProgramData\Charon\state.json" 'keep me'

Run $Setup $silent
Check 'charon.exe is installed' (Test-Path $exe)
Check 'it is in the Start menu' ((New-Object -ComObject WScript.Shell).CreateShortcut($lnk).TargetPath -eq $exe)
Check 'only once' (-not (Test-Path $own))
$found = $false
foreach ($i in 1..20) { if (Get-StartApps | Where-Object Name -eq 'Charon') { $found = $true; break }; Start-Sleep 1 }
Check 'Windows lists it among the Start apps, which search uses' $found
Check 'installed apps shows the version' ((Get-ItemProperty $key).DisplayVersion -eq $Version)
Check 'the Explorer menu now opens the installed copy' ((Get-ItemProperty "$menu\command").'(default)' -like "*$exe*")

# The updater replaces the exe in Program Files (with whatever GitHub's latest release is).
$before = (Get-FileHash $exe).Hash
cargo run -q -p charon-core --example selfupdate -- $exe
Check 'the updater ran' ($LASTEXITCODE -eq 0)
Check 'the old exe is set aside' ((Get-FileHash "$exe.old").Hash -eq $before)

Run $Setup $silent
Check 'a setup over an update works' ((Get-FileHash $exe).Hash -eq $before)

Run "$dir\unins000.exe" $silent
foreach ($i in 1..20) { if (-not (Test-Path $dir)) { break }; Start-Sleep 1 }
Check 'the folder is gone' (-not (Test-Path $dir))
Check 'the Start menu entry is gone' (-not (Test-Path $lnk))
Check 'the installed apps entry is gone' (-not (Test-Path $key))
Check 'the Explorer menu entry is gone' (-not (Test-Path $menu))
Check 'the record of moved programs stays' ((Get-Content "$env:ProgramData\Charon\state.json") -eq 'keep me')
