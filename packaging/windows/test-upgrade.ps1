param(
    [Parameter(Mandatory)] [string]$OldMsi,
    [Parameter(Mandatory)] [string]$NewMsi
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$upgradeCode = '{2C8DDD11-DB87-4AE2-BA54-1EF054599199}'
$directory = Join-Path $env:LOCALAPPDATA 'Nextcloud Tasks Desktop'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Nextcloud Tasks Desktop.lnk'
$desktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Nextcloud Tasks Desktop.lnk'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$installerKey = 'HKCU:\Software\NextcloudTasksDesktop\Installer'
$fixture = Join-Path $root ('target/installer/upgrade-fixture-' + [guid]::NewGuid().ToString())
$logDirectory = Join-Path $fixture 'logs'
$profileDirectory = Join-Path $env:LOCALAPPDATA 'NextcloudTasksDesktop\NextcloudTasksDesktop\data'
$preference = Join-Path $profileDirectory 'close-to-tray'
$resetMarker = Join-Path $profileDirectory 'reset-settings-on-uninstall'
$database = Join-Path $profileDirectory 'tasks.sqlite3'

function Get-BackgroundEntry {
    if (Test-Path -LiteralPath $runKey) {
        (Get-Item -LiteralPath $runKey).GetValue('NextTasks Background Service')
    }
}
function Get-StartupEntry {
    if (Test-Path -LiteralPath $runKey) {
        (Get-Item -LiteralPath $runKey).GetValue('Nextcloud Tasks Desktop')
    }
}
function Get-ProductCode([string]$path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($path, 0)
    $view = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property``='ProductCode'")
    $null = $view.Execute()
    $value = $view.Fetch().StringData(1)
    $null = $view.Close()
    return $value
}
function Get-ProductVersion([string]$path) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($path, 0)
    $view = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property``='ProductVersion'")
    $null = $view.Execute()
    $value = $view.Fetch().StringData(1)
    $null = $view.Close()
    return $value
}
function Has-Feature([string]$path, [string]$feature) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase($path, 0)
    $view = $db.OpenView("SELECT ``Feature`` FROM ``Feature``")
    $null = $view.Execute()
    $found = $false
    while ($row = $view.Fetch()) { if ($row.StringData(1) -eq $feature) { $found = $true } }
    $null = $view.Close()
    return $found
}
function Get-RelatedProducts {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    return @($installer.RelatedProducts($upgradeCode))
}
function Invoke-Msi([string[]]$MsiArgs) {
    $log = Join-Path $logDirectory ('msi-' + [guid]::NewGuid() + '.log')
    $process = Start-Process msiexec.exe -ArgumentList ($MsiArgs + @('/L*v', ('"' + $log + '"'))) -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(90000)) {
        Write-Warning "MSI process $($process.Id) is still active. Waiting for the transaction to finish. See $log"
        $process.WaitForExit()
    }
    return $process.ExitCode
}
function Assert-StartupTarget([string]$Executable) {
    $shell = New-Object -ComObject WScript.Shell
    if (-not (Test-Path -LiteralPath $desktopLink)) { throw 'The opted-in desktop shortcut is missing.' }
    $target = $shell.CreateShortcut($desktopLink).TargetPath
    if ($target -ne $Executable -or (Get-StartupEntry) -ne ('"' + $Executable + '"')) {
        throw 'Desktop shortcut or startup command points to the wrong installed executable.'
    }
}

$old = (Resolve-Path -LiteralPath $OldMsi).Path
$new = (Resolve-Path -LiteralPath $NewMsi).Path
$oldCode = Get-ProductCode $old
$newCode = Get-ProductCode $new
$oldVersion = [version](Get-ProductVersion $old)
$newVersion = [version](Get-ProductVersion $new)
if ($oldCode -eq $newCode -or $newVersion -le $oldVersion) { throw 'The new MSI must have a different product code and a higher version.' }
if ((Test-Path -LiteralPath $profileDirectory) -or (Test-Path -LiteralPath $directory) -or (Test-Path -LiteralPath $shortcut) -or
    (Test-Path -LiteralPath $desktopLink) -or (Get-BackgroundEntry) -or (Get-StartupEntry) -or
    (Test-Path -LiteralPath $installerKey) -or @(Get-RelatedProducts).Count -ne 0) {
    throw 'Existing installation or startup artifacts detected. Refusing upgrade test.'
}
New-Item -ItemType Directory -Path $logDirectory -Force | Out-Null

try {
    New-Item -ItemType Directory -Path $profileDirectory -ErrorAction Stop | Out-Null
    New-Item -ItemType File -Path $preference | Out-Null
    Set-Content -LiteralPath $database -Value 'preserve task data'
    # Install the old version with both optional sign-in features enabled.
    $features = 'MainFeature,DesktopShortcutFeature,StartupFeature'
    $hasBackground = Has-Feature $old 'BackgroundFeature'
    if ($hasBackground) { $features += ',BackgroundFeature' }
    $first = Invoke-Msi @('/i', ('"' + $old + '"'), "ADDLOCAL=$features", '/qn', '/norestart')
    if ($first -ne 0) { throw "Initial install returned $first." }
    $oldExe = Join-Path $directory 'nextcloud-tasks-desktop.exe'
    Assert-StartupTarget $oldExe
    $oldRelated = @(Get-RelatedProducts)
    if ($oldRelated.Count -ne 1 -or $oldRelated[0] -ne $oldCode) { throw 'Initial install registration is incorrect.' }

    # A same-user MSI major upgrade must carry the selected optional features forward.
    $upgrade = Invoke-Msi @('/i', ('"' + $new + '"'), '/qn', '/norestart')
    if ($upgrade -ne 0) { throw "Upgrade returned $upgrade." }
    $newExe = Join-Path $directory 'nextcloud-tasks-desktop.exe'
    Assert-StartupTarget $newExe
    if ($hasBackground -and (Get-BackgroundEntry) -ne ('"' + $newExe + '" --background-service')) {
        throw 'Upgrade did not retain the enabled background service.'
    }
    $related = @(Get-RelatedProducts)
    if ($related.Count -ne 1 -or $related[0] -ne $newCode) { throw 'Upgrade left an unexpected registered product.' }
    $marker = (Get-ItemProperty -LiteralPath $installerKey -ErrorAction Stop).ProductCode
    if ($marker -ne $newCode -or (Get-ItemProperty -LiteralPath $installerKey).Executable -ne $newExe -or
        [version](Get-Item -LiteralPath $newExe).VersionInfo.ProductVersion -ne $newVersion) { throw 'The installed product marker does not match the upgraded MSI.' }

    $downgrade = Invoke-Msi @('/i', ('"' + $old + '"'), '/qn', '/norestart')
    if ($downgrade -ne 1603 -and $downgrade -ne 1638) { throw "Expected downgrade rejection, received $downgrade." }
    if (@(Get-RelatedProducts).Count -ne 1 -or (Get-StartupEntry) -ne ('"' + $newExe + '"')) {
        throw 'Rejected downgrade changed the upgraded installation or startup entry.'
    }
    "Upgrade replaced $oldVersion with $newVersion, retained both optional features, and rejected downgrade."

    $exit = Invoke-Msi @('/x', $newCode, '/qn', '/norestart')
    if ($exit -ne 0) { throw "Upgrade fixture uninstall returned $exit." }
    if ((Test-Path -LiteralPath $directory) -or (Test-Path -LiteralPath $shortcut) -or
        (Test-Path -LiteralPath $desktopLink) -or (Get-BackgroundEntry) -or (Get-StartupEntry) -or @(Get-RelatedProducts).Count -ne 0) {
        throw 'Upgraded installation artifacts remain after uninstall.'
    }

    if (-not (Test-Path -LiteralPath $preference) -or (Get-Content -LiteralPath $database) -ne 'preserve task data') {
        throw 'Default uninstall failed to preserve settings and task data.'
    }

    # A clean current install leaves both optional features off by default.
    $fresh = Invoke-Msi @('/i', ('"' + $new + '"'), '/qn', '/norestart')
    if ($fresh -ne 0) { throw "Fresh install returned $fresh." }
    $newExe = Join-Path $directory 'nextcloud-tasks-desktop.exe'
    if ((Test-Path -LiteralPath $desktopLink) -or (Get-BackgroundEntry) -or (Get-StartupEntry)) { throw 'Fresh install unexpectedly enabled startup features.' }

    # Exercise the feature controls used by the app's Start at login setting.
    if (-not ('TasksMsiFeatureProbe' -as [type])) { Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class TasksMsiFeatureProbe {
    [DllImport("msi.dll", CharSet=CharSet.Unicode)]
    public static extern uint MsiSetInternalUI(uint level, IntPtr window);
    [DllImport("msi.dll", CharSet=CharSet.Unicode)]
    public static extern uint MsiConfigureFeatureW(string product, string feature, int state);
}
'@
    }
    [void][TasksMsiFeatureProbe]::MsiSetInternalUI(2, [IntPtr]::Zero)
    $local = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'StartupFeature', 3)
    if ($local -ne 0) { throw "Could not enable StartupFeature ($local)." }
    if ((Get-StartupEntry) -ne ('"' + $newExe + '"')) { throw 'Startup command is missing or incorrect.' }
    $service = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'BackgroundFeature', 3)
    if ($service -ne 0 -or (Get-BackgroundEntry) -ne ('"' + $newExe + '" --background-service')) {
        throw "Could not enable background service ($service)."
    }
    $service = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'BackgroundFeature', 2)
    if ($service -ne 0 -or (Get-BackgroundEntry) -or (Get-StartupEntry) -ne ('"' + $newExe + '"')) {
        throw "Could not disable background service independently ($service)."
    }
    $absent = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'StartupFeature', 2)
    if ($absent -ne 0 -or (Get-StartupEntry)) { throw "Could not disable StartupFeature ($absent)." }
    $local = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'DesktopShortcutFeature', 3)
    if ($local -ne 0 -or -not (Test-Path -LiteralPath $desktopLink)) { throw "Could not enable DesktopShortcutFeature ($local)." }
    $absent = [TasksMsiFeatureProbe]::MsiConfigureFeatureW($newCode, 'DesktopShortcutFeature', 2)
    if ($absent -ne 0 -or (Test-Path -LiteralPath $desktopLink)) { throw "Could not disable DesktopShortcutFeature ($absent)." }
    New-Item -ItemType File -Path $resetMarker | Out-Null
    $exit = Invoke-Msi @('/x', $newCode, '/qn', '/norestart')
    if ($exit -ne 0 -or (Test-Path -LiteralPath $preference) -or (Test-Path -LiteralPath $resetMarker) -or
        (Get-Content -LiteralPath $database) -ne 'preserve task data') {
        throw 'Opt-out uninstall must reset preferences and preserve tasks.'
    }
    Move-Item -LiteralPath $profileDirectory -Destination (Join-Path $fixture 'retained-profile')
    'Fresh install defaults are off; Start at login and desktop shortcut each enable and disable successfully.'
} finally {
    foreach ($code in @(Get-RelatedProducts)) {
        if ($code -notin @($oldCode, $newCode)) { throw 'Unexpected related product; refusing cleanup.' }
        $exit = Invoke-Msi @('/x', $code, '/qn', '/norestart')
        if ($exit -ne 0) { throw "Fixture uninstall returned $exit for $code." }
    }

}
if ((Test-Path -LiteralPath $directory) -or (Test-Path -LiteralPath $shortcut) -or
    (Test-Path -LiteralPath $desktopLink) -or (Get-BackgroundEntry) -or (Get-StartupEntry) -or @(Get-RelatedProducts).Count -ne 0) {
    throw 'Windows upgrade fixture left installation or startup artifacts behind.'
}
