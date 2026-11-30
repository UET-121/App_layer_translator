param(
    [string]$Publisher = "Le Thien Duc",
    [string]$Password = ""
)

$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent $PSScriptRoot
Push-Location $RootDir
try {
    New-Item -ItemType Directory -Force -Path "certs" | Out-Null

    $cert = New-SelfSignedCertificate `
        -Type CodeSigningCert `
        -Subject "CN=$Publisher, O=App Layer Translator" `
        -KeyAlgorithm RSA `
        -KeyLength 4096 `
        -HashAlgorithm SHA256 `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -NotAfter (Get-Date).AddYears(5)

    $securePass = if ([string]::IsNullOrEmpty($Password)) {
        New-Object System.Security.SecureString
    } else {
        ConvertTo-SecureString -String $Password -Force -AsPlainText
    }

    Export-PfxCertificate -Cert $cert -FilePath "certs\codesign.pfx" -Password $securePass | Out-Null
    Export-Certificate -Cert $cert -FilePath "certs\publisher.cer" | Out-Null

    $b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Resolve-Path "certs\codesign.pfx")))
    [IO.File]::WriteAllText((Join-Path (Resolve-Path "certs") "codesign.pfx.b64.txt"), $b64)

    Write-Host "Created:" -ForegroundColor Green
    Write-Host "  - certs\codesign.pfx           (keep secret!)"
    Write-Host "  - certs\publisher.cer          (run .\scripts\trust-publisher.ps1 to trust on this PC)"
    Write-Host "  - certs\codesign.pfx.b64.txt   (paste into GitHub Secret WINDOWS_SIGN_PFX_B64)"
}
finally {
    Pop-Location
}
