#Requires -RunAsAdministrator
<#
.SYNOPSIS
  Windows Moonlight client: Tailscale (joined to Headscale) + Moonlight.
.PARAMETER AuthKey
  Tagged key: headscale preauthkeys create --tags tag:rd-client
  (admin device: --tags tag:rd-client,tag:rd-admin). Prompted if omitted.
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\windows.ps1 -LoginServer https://headscale.example.com
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$LoginServer,
  [string]$AuthKey
)
$ErrorActionPreference = 'Stop'

foreach ($id in 'Tailscale.Tailscale', 'MoonlightGameStreamingProject.Moonlight') {
  & winget install --id $id --exact --silent --accept-package-agreements --accept-source-agreements
}

$ts = Join-Path $env:ProgramFiles 'Tailscale\tailscale.exe'
if (-not $AuthKey) {
  $sec = Read-Host -AsSecureString 'Tagged pre-auth key (tag:rd-client)'
  $AuthKey = [Runtime.InteropServices.Marshal]::PtrToStringBSTR([Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec))
}
$keyFile = Join-Path $env:TEMP ("ts-authkey-{0}.txt" -f [guid]::NewGuid())
try {
  [IO.File]::WriteAllText($keyFile, $AuthKey.Trim())
  # No --advertise-tags: the tag comes from the key (headscale rejects both together).
  & $ts up "--login-server=$LoginServer" "--auth-key=file:$keyFile" --timeout=120s
  if ($LASTEXITCODE -ne 0) { throw "tailscale up failed (exit $LASTEXITCODE)" }
}
finally { Remove-Item -Force -ErrorAction SilentlyContinue $keyFile }

& $ts status
Write-Host 'Next: open Moonlight -> Add PC manually -> <host tailnet IP>, then pair with the PIN.'
