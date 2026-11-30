param(
    [string]$Features = ""
)

$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
Push-Location $RootDir
try {
    New-Item -ItemType Directory -Force -Path "dist" | Out-Null
    $env:DOCKER_BUILDKIT = "1"

    docker build `
        -f Dockerfile.windows `
        --target export `
        --build-arg "CARGO_FEATURES=$Features" `
        --output "type=local,dest=./dist" `
        .

    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }

    Write-Host "`nBuild artifacts in .\dist:" -ForegroundColor Green
    Get-ChildItem -Path "dist" | Format-Table Name, Length, LastWriteTime
    Get-Content "dist\SHA256SUMS.txt"
}
finally {
    Pop-Location
}
