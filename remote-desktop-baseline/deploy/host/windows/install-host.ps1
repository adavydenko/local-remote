#Requires -RunAsAdministrator
<#
.SYNOPSIS
  Windows remote-desktop host: Tailscale (joined to Headscale) + Sunshine,
  reachable only over the tailnet.

.DESCRIPTION
  1. Installs Tailscale and Sunshine with winget (skips if already installed).
  2. Joins the tailnet with a *tagged* pre-auth key (tag:rd-host). Do not add
     --advertise-tags: headscale v0.29 rejects it together with an auth key.
  3. Merges hardening keys into %ProgramFiles%\Sunshine\config\sunshine.conf.
  4. Sets the Sunshine web UI credentials (sunshine.exe --creds).
  5. Replaces the installer's allow-any "Sunshine" firewall rule with rules
     that only admit tailnet sources and block everything else.
  Idempotent: re-run after Sunshine upgrades (the installer re-adds its rule)
  or if the host's tailnet IP changes.

.PARAMETER LoginServer
  Headscale URL, e.g. https://headscale.example.com

.PARAMETER AuthKey
  Tagged pre-auth key (headscale preauthkeys create --tags tag:rd-host).
  Prompted for if omitted and the node is not yet logged in.

.PARAMETER NoBind
  Do not set bind_address. Sunshine then listens on all interfaces (firewall
  still blocks non-tailnet sources) and the web UI is restricted to localhost.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\install-host.ps1 -LoginServer https://headscale.example.com
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$LoginServer,
  [string]$AuthKey,
  [string]$HostName = $env:COMPUTERNAME.ToLower(),
  [string]$SunshineUser = 'aleksandr',
  [string]$SunshineVersion = '2026.914.233613',
  [string]$TailscaleVersion = '',
  [switch]$NoBind,
  [switch]$SkipPowerSettings,
  [switch]$InstallVirtualDisplay
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$TailscaleExe = Join-Path $env:ProgramFiles 'Tailscale\tailscale.exe'
$SunshineDir = Join-Path $env:ProgramFiles 'Sunshine'
$SunshineExe = Join-Path $SunshineDir 'sunshine.exe'
$SunshineConf = Join-Path $SunshineDir 'config\sunshine.conf'
$SunshineService = 'SunshineService'
$FwGroup = 'RemoteDesktopBaseline'

$TcpPorts = @('47984', '47989', '47990', '48010')
$UdpPorts = @('47998-48000')
$Tailnet = @('100.64.0.0/10', 'fd7a:115c:a1e0::/48')
# Everything except the tailnet ranges and loopback.
$NonTailnet = @(
  '0.0.0.0-100.63.255.255', '100.128.0.0-126.255.255.255', '128.0.0.0-255.255.255.255',
  '::2-fd7a:115c:a1df:ffff:ffff:ffff:ffff:ffff', 'fd7a:115c:a1e1::-ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff'
)

function Write-Step([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }

function Install-WingetPackage([string]$Id, [string]$Version, [string]$Exe) {
  if (Test-Path $Exe) { Write-Host "    $Id already installed"; return }
  if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
    throw 'winget not found. Install "App Installer" from the Microsoft Store, or install the MSI manually.'
  }
  $wingetArgs = @('install', '--id', $Id, '--exact', '--silent', '--scope', 'machine',
    '--accept-package-agreements', '--accept-source-agreements')
  if ($Version) { $wingetArgs += @('--version', $Version) }
  & winget @wingetArgs
  if (-not (Test-Path $Exe)) { throw "winget install of $Id failed (exit $LASTEXITCODE)" }
}

function Get-PlainText([securestring]$Secure) {
  $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($Secure)
  try { return [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr) }
  finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
}

function Merge-ConfValue([System.Collections.Generic.List[string]]$Lines, [string]$Key, [string]$Value) {
  $pattern = '^\s*' + [regex]::Escape($Key) + '\s*='
  for ($i = $Lines.Count - 1; $i -ge 0; $i--) { if ($Lines[$i] -match $pattern) { $Lines.RemoveAt($i) } }
  if (-not [string]::IsNullOrEmpty($Value)) { $Lines.Add("$Key = $Value") }
}

# --- 1. Packages ------------------------------------------------------------
Write-Step 'Installing Tailscale and Sunshine (winget)'
Install-WingetPackage -Id 'Tailscale.Tailscale' -Version $TailscaleVersion -Exe $TailscaleExe
Install-WingetPackage -Id 'LizardByte.Sunshine' -Version $SunshineVersion -Exe $SunshineExe
if ($InstallVirtualDisplay) {
  # Virtual monitor for headless hosts (no dummy HDMI plug). Reboot afterwards.
  & winget install --id VirtualDrivers.Virtual-Display-Driver --exact --silent --accept-package-agreements --accept-source-agreements
}

# --- 2. Join the tailnet ----------------------------------------------------
Write-Step 'Joining the tailnet'
$deadline = (Get-Date).AddSeconds(60)
while (-not (Get-Service -Name 'Tailscale' -ErrorAction SilentlyContinue | Where-Object Status -eq 'Running')) {
  if ((Get-Date) -gt $deadline) { throw 'Tailscale service is not running' }
  Start-Sleep -Seconds 2
}
$state = (& $TailscaleExe status --json | ConvertFrom-Json).BackendState
if ($state -ne 'Running') {
  if (-not $AuthKey) {
    $AuthKey = Get-PlainText (Read-Host -AsSecureString 'Tagged pre-auth key (tag:rd-host)')
  }
  $keyFile = Join-Path $env:TEMP ("ts-authkey-{0}.txt" -f [guid]::NewGuid())
  try {
    [IO.File]::WriteAllText($keyFile, $AuthKey.Trim())
    # --unattended keeps tailscaled connected with nobody logged in (needed for a host).
    & $TailscaleExe up "--login-server=$LoginServer" "--auth-key=file:$keyFile" "--hostname=$HostName" --unattended --timeout=120s
    if ($LASTEXITCODE -ne 0) { throw "tailscale up failed (exit $LASTEXITCODE)" }
  }
  finally { Remove-Item -Force -ErrorAction SilentlyContinue $keyFile }
}
else {
  Write-Host '    already logged in; making sure unattended mode is on'
  & $TailscaleExe set --unattended
}
$TsIp = $null
$deadline = (Get-Date).AddSeconds(60)
while (-not $TsIp) {
  $TsIp = (& $TailscaleExe ip -4 2>$null | Select-Object -First 1)
  if (-not $TsIp) {
    if ((Get-Date) -gt $deadline) { throw 'no tailnet IPv4 address' }
    Start-Sleep -Seconds 2
  }
}
$TsIp = $TsIp.Trim()
Write-Host "    tailnet IPv4: $TsIp"

# --- 3. Sunshine config -----------------------------------------------------
Write-Step "Hardening $SunshineConf"
if (Get-Service -Name $SunshineService -ErrorAction SilentlyContinue) { Stop-Service -Name $SunshineService -Force }
$lines = New-Object 'System.Collections.Generic.List[string]'
if (Test-Path $SunshineConf) {
  Copy-Item $SunshineConf "$SunshineConf.bak-$(Get-Date -Format yyyyMMddHHmmss)"
  foreach ($l in [IO.File]::ReadAllLines($SunshineConf)) { $lines.Add($l) }
}
Merge-ConfValue $lines 'upnp' 'disabled'
# Tailnet clients (100.64.0.0/10, fd7a::/48) count as LAN for Sunshine, so the
# LAN mode is the one that applies; 2 = reject clients that cannot encrypt.
Merge-ConfValue $lines 'lan_encryption_mode' '2'
Merge-ConfValue $lines 'wan_encryption_mode' '2'
Merge-ConfValue $lines 'address_family' 'ipv4'
if ($NoBind) {
  Merge-ConfValue $lines 'bind_address' $null
  Merge-ConfValue $lines 'origin_web_ui_allowed' 'pc'
}
else {
  # bind_address applies to every listener, including the web UI, so the UI is
  # at https://<tailnet-ip>:47990 (not localhost) and must allow "lan" origins.
  Merge-ConfValue $lines 'bind_address' $TsIp
  Merge-ConfValue $lines 'origin_web_ui_allowed' 'lan'
}
New-Item -ItemType Directory -Force -Path (Split-Path $SunshineConf) | Out-Null
[IO.File]::WriteAllLines($SunshineConf, $lines, (New-Object Text.UTF8Encoding($false)))

# --- 4. Web UI credentials --------------------------------------------------
Write-Step "Setting Sunshine web UI credentials for '$SunshineUser'"
while ($true) {
  $p1 = Get-PlainText (Read-Host -AsSecureString 'New Sunshine web UI password (min 16 chars)')
  $p2 = Get-PlainText (Read-Host -AsSecureString 'Repeat password')
  if ($p1 -ne $p2) { Write-Warning 'Passwords differ'; continue }
  if ($p1.Length -lt 16) { Write-Warning 'Use at least 16 characters'; continue }
  # Windows PowerShell 5.1 mangles embedded double quotes in native arguments.
  if ($p1.Contains('"')) { Write-Warning 'Avoid the " character'; continue }
  break
}
& $SunshineExe --creds $SunshineUser $p1
if ($LASTEXITCODE -ne 0) { throw "sunshine.exe --creds failed (exit $LASTEXITCODE)" }
Remove-Variable p1, p2

# --- 5. Firewall ------------------------------------------------------------
Write-Step 'Firewall: Sunshine reachable from the tailnet only'
# Installer rule (add-firewall-rule.bat): allow sunshine.exe TCP+UDP from anywhere.
Get-NetFirewallRule -DisplayName 'Sunshine' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
Get-NetFirewallRule -Group $FwGroup -ErrorAction SilentlyContinue | Remove-NetFirewallRule
$common = @{ Group = $FwGroup; Direction = 'Inbound'; Profile = 'Any'; Enabled = 'True' }
New-NetFirewallRule @common -DisplayName 'Sunshine tailnet TCP' -Action Allow -Protocol TCP `
  -LocalPort $TcpPorts -RemoteAddress $Tailnet -LocalAddress $Tailnet | Out-Null
New-NetFirewallRule @common -DisplayName 'Sunshine tailnet UDP' -Action Allow -Protocol UDP `
  -LocalPort $UdpPorts -RemoteAddress $Tailnet -LocalAddress $Tailnet | Out-Null
# Block rules win over any allow rule (including a re-added installer rule).
New-NetFirewallRule @common -DisplayName 'Sunshine block non-tailnet TCP' -Action Block -Protocol TCP `
  -LocalPort $TcpPorts -RemoteAddress $NonTailnet | Out-Null
New-NetFirewallRule @common -DisplayName 'Sunshine block non-tailnet UDP' -Action Block -Protocol UDP `
  -LocalPort $UdpPorts -RemoteAddress $NonTailnet | Out-Null
New-NetFirewallRule @common -DisplayName 'Sunshine block non-tailnet (program)' -Action Block `
  -Program $SunshineExe -RemoteAddress $NonTailnet | Out-Null

# --- 6. Power ---------------------------------------------------------------
if (-not $SkipPowerSettings) {
  Write-Step 'Power: never sleep/hibernate on AC (display may still turn off)'
  & powercfg /change standby-timeout-ac 0
  & powercfg /change hibernate-timeout-ac 0
}

# --- 7. Start ---------------------------------------------------------------
Write-Step 'Starting Sunshine service'
Set-Service -Name $SunshineService -StartupType Automatic
Start-Service -Name $SunshineService

$ui = if ($NoBind) { 'https://localhost:47990 (on this PC only)' } else { "https://${TsIp}:47990 (from the tag:rd-admin device)" }
Write-Host ''
Write-Host "Done. Host tailnet IP: $TsIp  (MagicDNS: $HostName)"
Write-Host "  Moonlight: Add PC manually -> $TsIp"
Write-Host "  Web UI (PIN pairing): $ui"
Write-Host '  Check: tailscale status; Sunshine log at %ProgramFiles%\Sunshine\config\sunshine.log'
