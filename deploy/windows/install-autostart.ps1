# PocketDesk Windows User-Session Autostart Installer (Recommended for Desktop Screen + SendInput)
# Run in PowerShell (Run as Administrator for firewall rules).

param(
    [string]$BinaryPath = "$PSScriptRoot\..\..\target\release\pd-agent.exe",
    [string]$ClientDist = "$PSScriptRoot\..\..\client\dist",
    [string]$DataDir = "$env:LOCALAPPDATA\PocketDesk",
    [int]$Port = 8443,
    [switch]$Cloudflare,
    [string]$PublicUrl = ""
)

$ErrorActionPreference = "Stop"

$ResolvedBin = (Resolve-Path $BinaryPath).Path
$ResolvedDist = (Resolve-Path $ClientDist).Path

if (-not (Test-Path $DataDir)) {
    New-Item -ItemType Directory -Path $DataDir | Out-Null
}

# Open Windows Defender Firewall for local HTTPS/WSS + WebRTC UDP
New-NetFirewallRule -DisplayName "PocketDesk HTTPS/WSS" -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -ErrorAction SilentlyContinue | Out-Null
New-NetFirewallRule -DisplayName "PocketDesk WebRTC UDP" -Direction Inbound -Protocol UDP -LocalPort 49152-65535 -Action Allow -ErrorAction SilentlyContinue | Out-Null

$ArgList = "--port $Port --data-dir `"$DataDir`" --client-dist `"$ResolvedDist`""
if ($Cloudflare) {
    $ArgList += " --cloudflare"
}
if ($PublicUrl -ne "") {
    $ArgList += " --public-url `"$PublicUrl`""
}

$Action = New-ScheduledTaskAction -Execute $ResolvedBin -Argument $ArgList
$Trigger = New-ScheduledTaskTrigger -AtLogOn
$Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)

Register-ScheduledTask -TaskName "PocketDeskAgent" -Action $Action -Trigger $Trigger -Settings $Settings -Force | Out-Null
Start-ScheduledTask -TaskName "PocketDeskAgent"

Write-Host "PocketDesk interactive task started on port $Port."
Write-Host "Run '& `"$ResolvedBin`" pair --data-dir `"$DataDir`"' to generate a one-time QR code."
