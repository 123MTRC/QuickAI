# Command registration check.
#
# Why this exists: a Tauri command needs TWO things --
#   1) #[tauri::command] on the function
#   2) an entry in generate_handler![...] inside src-tauri/src/lib.rs
# Forgetting #2 does NOT fail the build. The app compiles, starts, and looks
# fine; the failure only shows up at runtime as "command not found", and only
# when that particular feature is actually used.
#
# This script diffs the two lists. Called by scripts\check.cmd.
#
# ASCII-only: Windows PowerShell 5.1 reads .ps1 as ANSI unless there is a BOM,
# and non-ASCII bytes then break the script (same trap as .cmd/.bat).

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$src = Join-Path $root 'src-tauri\src'

# ---- A: every function tagged with #[tauri::command] ----
$defined = @{}
foreach ($f in Get-ChildItem -Path $src -Filter *.rs -File) {
    $lines = Get-Content $f.FullName -Encoding UTF8
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -notmatch '^\s*#\[tauri::command\]') { continue }
        for ($j = $i + 1; $j -lt $lines.Count; $j++) {
            if ($lines[$j] -match '^\s*(pub\s+)?(async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[\(<]') {
                $defined[$Matches[3]] = $f.Name
                break
            }
            # safety net: only look at the few lines right below the attribute
            if ($j -gt $i + 4) { break }
        }
    }
}

# ---- B: every entry inside generate_handler![ ... ] ----
$lib = Get-Content (Join-Path $src 'lib.rs') -Encoding UTF8
$registered = @{}
$inList = $false
foreach ($line in $lib) {
    if (-not $inList) {
        if ($line -match 'generate_handler!\s*\[') { $inList = $true }
        continue
    }
    # The list is closed by a line like "        ])" -- note the order is ] then ).
    # Getting this backwards means we never stop and go on to scan the whole file,
    # which produces bogus "registered but not defined" entries.
    if ($line -match '^\s*\]\s*\)') { break }
    # The last entry has no trailing comma, so it must be optional.
    if ($line -match '^\s*([A-Za-z0-9_:]+)\s*,?\s*$') {
        $full = $Matches[1]
        $registered[$full.Split('::')[-1]] = $full
    }
}

# ---- diff ----
$missing = @($defined.Keys | Where-Object { -not $registered.ContainsKey($_) } | Sort-Object)
$stale   = @($registered.Keys | Where-Object { -not $defined.ContainsKey($_) } | Sort-Object)

Write-Output "commands defined   : $($defined.Count)"
Write-Output "commands registered: $($registered.Count)"

$bad = $false
if ($missing.Count -gt 0) {
    $bad = $true
    Write-Output ''
    Write-Output 'MISSING from generate_handler! (will fail at runtime):'
    foreach ($n in $missing) { Write-Output "  - $n    (defined in $($defined[$n]))" }
}
if ($stale.Count -gt 0) {
    $bad = $true
    Write-Output ''
    Write-Output 'Registered but NOT defined (leftover after a rename/move):'
    foreach ($n in $stale) { Write-Output "  - $($registered[$n])" }
}
if ($bad) { exit 1 }

Write-Output 'OK: every command is registered.'
exit 0
