# Builds a signed release and publishes it to GitHub Releases.
# Installed apps pick it up on their next update check.
# If it stops halfway, run it again with the same version: it skips what is already done.
# Usage: .\scripts\release.ps1 -Version 0.2.0 -Notes "What changed"
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$Notes = ''
)
$ErrorActionPreference = 'Stop'
$repo = 'invu1318/deskwidget'
$key = Join-Path $env:USERPROFILE '.tauri\deskwidget.key'
$tag = "v$Version"
if (-not $Notes) { $Notes = $tag }
Set-Location (Split-Path $PSScriptRoot -Parent)

function Invoke-Checked([string]$What, [scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE) { throw "$What failed (exit code $LASTEXITCODE)." }
}

$name = "DeskWidget_${Version}_x64-setup.exe"
$assets = $name, "$name.sig", 'latest.json'

# Returns nothing if the release does not exist. Listing also shows a draft that an interrupted upload left behind.
function Get-Release {
    $releases = Invoke-Checked 'Listing releases' { gh release list --repo $repo --limit 100 --json tagName } | ConvertFrom-Json
    if (@($releases | ForEach-Object { $_.tagName }) -notcontains $tag) { return }
    Invoke-Checked 'Reading the release' { gh release view $tag --repo $repo --json isDraft,assets } | ConvertFrom-Json
}

function Test-Complete($Release) {
    $uploaded = @($Release.assets | Where-Object { $_.state -eq 'uploaded' } | ForEach-Object { $_.name })
    -not $Release.isDraft -and -not ($assets | Where-Object { $uploaded -notcontains $_ })
}

# Everything that can fail for a reason outside the build is checked before any file changes.
$release = Get-Release
if ($release -and (Test-Complete $release)) {
    Write-Host "$tag is already published."
    exit 0
}
if (Invoke-Checked 'git status' { git status --porcelain }) { throw 'Commit or discard local changes before releasing.' }
foreach ($file in $key, "$key.password") {
    if (-not (Test-Path $file)) { throw "Signing file not found: $file" }
}

# A tag that is already on GitHub is final; one that never got there may move to the commit being released.
# For an annotated tag the last line is the commit it points to.
$remoteTag = @(Invoke-Checked 'Reading the remote tag' { git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" })
if ($remoteTag) {
    $head = Invoke-Checked 'git rev-parse' { git rev-parse HEAD }
    if (($remoteTag[-1] -split '\s')[0] -ne $head) {
        throw "$tag is already on GitHub at another commit. Run 'git checkout $tag' and this script again to finish it, or release a new version."
    }
} else {
    Invoke-Checked 'Checking that the branch can be pushed' { git push --dry-run origin HEAD }
}

# Version lives in package.json (tauri.conf.json reads it); keep Cargo.toml in sync. The build updates Cargo.lock.
$versionFiles = 'package.json', 'package-lock.json', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock'
$committed = $false
try {
    Invoke-Checked 'npm version' { npm version $Version --no-git-tag-version --allow-same-version | Out-Null }
    $cargo = Join-Path (Get-Location) 'src-tauri\Cargo.toml'
    $text = [IO.File]::ReadAllText($cargo) -replace '(?m)^version = ".*"', "version = `"$Version`""
    [IO.File]::WriteAllText($cargo, $text)

    $env:TAURI_SIGNING_PRIVATE_KEY = [IO.File]::ReadAllText($key)
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = [IO.File]::ReadAllText("$key.password")
    Invoke-Checked 'The build' { npm run tauri build }

    $nsis = Join-Path (Get-Location) 'src-tauri\target\release\bundle\nsis'
    $installer = Join-Path $nsis $name
    $latest = Join-Path $nsis 'latest.json'
    $manifest = [ordered]@{
        version   = $Version
        notes     = $Notes
        pub_date  = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
        platforms = @{
            'windows-x86_64' = @{
                signature = [IO.File]::ReadAllText("$installer.sig").Trim()
                url       = "https://github.com/$repo/releases/download/$tag/$name"
            }
        }
    }
    [IO.File]::WriteAllText($latest, ($manifest | ConvertTo-Json -Depth 5))
    # Passed as a file because Windows PowerShell breaks arguments that contain quotes.
    $notesFile = Join-Path $nsis 'notes.md'
    [IO.File]::WriteAllText($notesFile, $Notes)

    Invoke-Checked 'git add' { git add -- $versionFiles }
    git diff --cached --quiet
    if ($LASTEXITCODE -gt 1) { throw "git diff failed (exit code $LASTEXITCODE)." }
    # Nothing is staged when an earlier run already made the commit.
    if ($LASTEXITCODE -eq 1) { Invoke-Checked 'git commit' { git commit -m $tag } }
    $committed = $true
} finally {
    Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
    if (-not $committed) {
        # These files were clean when the script started, so this only undoes the version change.
        git checkout HEAD -- $versionFiles
        if ($LASTEXITCODE) { Write-Warning "Could not undo the version change in: $($versionFiles -join ', ')" }
    }
}

if (-not $remoteTag) {
    Invoke-Checked 'git tag' { git tag --force $tag }
    # The branch and the tag arrive together or not at all.
    Invoke-Checked 'git push' { git push --atomic origin HEAD "refs/tags/$tag" }
}

$files = $installer, "$installer.sig", $latest
if ($release) {
    Invoke-Checked 'Uploading the files' { gh release upload $tag $files --repo $repo --clobber }
    Invoke-Checked 'Publishing the release' { gh release edit $tag --repo $repo --title $tag --notes-file $notesFile --draft=false }
} else {
    Invoke-Checked 'Creating the release' { gh release create $tag $files --repo $repo --title $tag --notes-file $notesFile }
}
if (-not (Test-Complete (Get-Release))) { throw "$tag is on GitHub but not complete. Run this script again with the same version." }
Write-Host "$tag is published."
