$ErrorActionPreference = "Stop"

$Repo = "ferdzo/dbmng"
$Version = if ($env:DBMNG_VERSION) { $env:DBMNG_VERSION } else { "latest" }
$InstallDir = if ($env:DBMNG_INSTALL_DIR) { $env:DBMNG_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "dbmng\bin" }
$SkipVerify = ($env:DBMNG_SKIP_VERIFY -eq "1")

$Archive = "dbmng-windows-x86_64.zip"
$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("dbmng-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Archive ($Version)..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ZipPath

    if ($SkipVerify) {
        Write-Warning "Skipping SHA-256 checksum verification (DBMNG_SKIP_VERIFY=1)."
    } else {
        try {
            Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
        } catch {
            throw "Failed to download SHA256SUMS.txt (set DBMNG_SKIP_VERIFY=1 to bypass): $($_.Exception.Message)"
        }
        $Line = Get-Content $SumsPath | Where-Object { $_ -match "\s+$([regex]::Escape($Archive))$" } | Select-Object -First 1
        if (-not $Line) {
            throw "No SHA-256 entry found for $Archive in SHA256SUMS.txt"
        }
        $Expected = ($Line -split "\s+")[0].ToLowerInvariant()
        $Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($Actual -ne $Expected) {
            throw "SHA-256 checksum mismatch for $Archive (expected $Expected, got $Actual)"
        }
        Write-Host "Verified SHA-256 checksum."
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force
    Copy-Item -Path (Join-Path $TmpDir "dbmng.exe") -Destination (Join-Path $InstallDir "dbmng.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $UserPath) { $UserPath = "" }
    $PathParts = $UserPath -split ";" | Where-Object { $_ -ne "" }
    if ($PathParts -notcontains $InstallDir) {
        $NewPath = ($PathParts + $InstallDir) -join ";"
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to your user PATH (restart your terminal to use 'dbmng')."
    }

    Write-Host ""
    Write-Host "dbmng installed to $(Join-Path $InstallDir 'dbmng.exe')"
    Write-Host "Run 'dbmng' to launch."
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
