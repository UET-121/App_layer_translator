param(
    [string]$CertPath = "",
    [switch]$Machine
)

$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($CertPath)) {
    $CertPath = Join-Path $RootDir "certs\publisher.cer"
}

if (-not (Test-Path $CertPath)) {
    Write-Error "Certificate not found at '$CertPath'. Run .\scripts\create-signing-cert.ps1 first."
}

$scope = if ($Machine) { "LocalMachine" } else { "CurrentUser" }

Write-Host "Importing Publisher certificate into $scope\Root and $scope\TrustedPublisher..." -ForegroundColor Cyan
Import-Certificate -FilePath $CertPath -CertStoreLocation "Cert:\$scope\Root" | Out-Null
Import-Certificate -FilePath $CertPath -CertStoreLocation "Cert:\$scope\TrustedPublisher" | Out-Null

Write-Host "Done! Windows now trusts binaries signed by this Publisher certificate." -ForegroundColor Green
