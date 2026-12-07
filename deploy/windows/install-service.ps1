# PocketDesk Windows Service + Session-0 Helper Installation Script
# Run as Administrator in PowerShell.

param(
    [string]$BinaryPath = "C:\Program Files\PocketDesk\pocketdesk-agent.exe",
    [string]$DataDir = "C:\ProgramData\PocketDesk",
    [int]$Port = 8443
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $DataDir)) {
    New-Item -ItemType Directory -Path $DataDir | Out-Null
}

# Restrict DataDir ACL to SYSTEM and Administrators only (Zero-Trust encrypted keystore protection)
icacls $DataDir /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)F" | Out-Null

# Allow inbound HTTPS/WSS + WebRTC UDP traffic through Windows Defender Firewall
New-NetFirewallRule -DisplayName "PocketDesk HTTPS/Signaling" -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -ErrorAction SilentlyContinue | Out-Null
New-NetFirewallRule -DisplayName "PocketDesk WebRTC UDP" -Direction Inbound -Protocol UDP -LocalPort 49152-65535 -Action Allow -ErrorAction SilentlyContinue | Out-Null

# Register system service (runs pre-login; launches user-session DXGI capture helper via WTSQueryUserToken/CreateProcessAsUser)
sc.exe create PocketDeskAgent binPath= "`"$BinaryPath`" --daemon --data-dir `"$DataDir`" --port $Port" start= auto DisplayName= "PocketDesk Remote Access Agent" | Out-Null
sc.exe description PocketDeskAgent "Zero-Trust remote desktop, PTY, file transfer, and telemetry agent." | Out-Null
sc.exe failure PocketDeskAgent reset= 86400 actions= restart/3000/restart/5000/restart/10000 | Out-Null

Write-Host "PocketDesk service installed. Run '& `"$BinaryPath`" pair --data-dir `"$DataDir`"' to generate a one-time QR pairing session."
