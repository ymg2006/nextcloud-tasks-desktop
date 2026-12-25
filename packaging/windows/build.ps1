param(
    [string]$WixPath = (Join-Path $PSScriptRoot '../../target/wix/wix.exe'),
    [ValidatePattern('^\d{1,3}\.\d{1,3}\.\d{1,5}$')]
    [string]$Version,
    [string]$OutputPath = '',
    [ValidatePattern('^[0-9A-Fa-f]{40}$')] [string]$SigningThumbprint,
    [ValidatePattern('^https://[^\s]+$')] [string]$TimestampUrl,
    [string]$SignTool = 'signtool.exe'
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
function Set-ReleaseSignature([string]$Path) {
    & $SignTool sign /sha1 $SigningThumbprint /fd SHA256 /tr $TimestampUrl /td SHA256 $Path
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $Path." }
    & $SignTool verify /pa /all $Path
    if ($LASTEXITCODE -ne 0) { throw "Signature verification failed for $Path." }
}
if ([bool]$SigningThumbprint -ne [bool]$TimestampUrl) {
    throw 'Signing requires both a certificate thumbprint and an HTTPS timestamp URL.'
}
Push-Location $root
try {
    cargo build --release -p nextcloud-tasks-desktop --locked
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
    $binary = Join-Path $root 'target/release/nextcloud-tasks-desktop.exe'
    $binaryVersion = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
    if ($Version -and $Version -ne $binaryVersion) { throw 'MSI and application versions must match.' }
    $Version = $binaryVersion
    if ($Version -notmatch '^\d{1,3}\.\d{1,3}\.\d{1,5}$') { throw 'A three-part numeric version is required.' }
    $parts = $Version.Split('.') | ForEach-Object { [int]$_ }
    if ($parts[0] -gt 255 -or $parts[1] -gt 255 -or $parts[2] -gt 65535) { throw 'MSI version components are out of range.' }
    $output = if ($OutputPath) { [System.IO.Path]::GetFullPath($OutputPath, $root) } else { Join-Path $root "target/installer/nextcloud-tasks-desktop-$Version-windows-x64.msi" }
    New-Item -ItemType Directory -Force -Path (Split-Path $output) | Out-Null
    if ($SigningThumbprint) {
        $staging = Join-Path $root ('target/installer/sign-' + [guid]::NewGuid())
        New-Item -ItemType Directory -Path $staging | Out-Null
        Copy-Item -LiteralPath $binary -Destination $staging
        $binary = Join-Path $staging 'nextcloud-tasks-desktop.exe'
        Set-ReleaseSignature $binary
    }
    python scripts/third-party.py
    if ($LASTEXITCODE) { throw "Could not collect dependency notices." }
    & $WixPath build -arch x64 -d "AppBinary=$binary" -d "AppVersion=$Version" (Join-Path $PSScriptRoot 'Package.wxs') -o $output
    if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
    if ($SigningThumbprint) { Set-ReleaseSignature $output }
    Get-FileHash -LiteralPath $output -Algorithm SHA256
} finally {
    Pop-Location
}
