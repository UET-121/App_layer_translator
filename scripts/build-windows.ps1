param(
    [string]$Features = "",
    [string]$SignPfx = "certs\codesign.pfx",
    [string]$SignPassword = ""
)

$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
Push-Location $RootDir
$tmpPass = $null
try {
    New-Item -ItemType Directory -Force -Path "dist" | Out-Null
    $env:DOCKER_BUILDKIT = "1"

    $argsList = @(
        "build",
        "-f", "Dockerfile.windows",
        "--target", "export",
        "--build-arg", "CARGO_FEATURES=$Features",
        "--output", "type=local,dest=./dist"
    )

    if (Test-Path $SignPfx) {
        $tmpPass = [System.IO.Path]::GetTempFileName()
        [System.IO.File]::WriteAllText($tmpPass, $SignPassword)
        $argsList += @("--secret", "id=sign_pfx,src=$SignPfx")
        $argsList += @("--secret", "id=sign_pass,src=$tmpPass")
        Write-Host "Using Authenticode certificate: $SignPfx" -ForegroundColor Cyan
    } else {
        Write-Host "Note: No $SignPfx found; building unsigned executable." -ForegroundColor Yellow
    }

    $argsList += "."

    & docker @argsList
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }

    Write-Host "`nBuild artifacts in .\dist:" -ForegroundColor Green
    Get-ChildItem -Path "dist" | Format-Table Name, Length, LastWriteTime
    Get-Content "dist\SHA256SUMS.txt"
}
finally {
    if ($tmpPass -and (Test-Path $tmpPass)) {
        Remove-Item -Force $tmpPass -ErrorAction SilentlyContinue
    }
    Pop-Location
}
