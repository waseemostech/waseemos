# Run from any directory. Never overwrite an existing deployment credential.
$ErrorActionPreference = 'Stop'
$repoDirectory = Split-Path -Parent $PSScriptRoot
$secretDirectory = Join-Path $repoDirectory 'secrets'
$secretPath = Join-Path $secretDirectory 'gateway-token.txt'
if (Test-Path -LiteralPath $secretPath) { throw 'Gateway token already exists; keeping the existing credential.' }
New-Item -ItemType Directory -Path $secretDirectory -Force | Out-Null
$bytes = New-Object byte[] 32
$generator = [System.Security.Cryptography.RandomNumberGenerator]::Create()
try { $generator.GetBytes($bytes) } finally { $generator.Dispose() }
$token = [System.BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
$file = [System.IO.File]::Open($secretPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write)
try {
    $encoded = [System.Text.Encoding]::UTF8.GetBytes($token + "`n")
    $file.Write($encoded, 0, $encoded.Length)
} finally { $file.Dispose() }
Write-Output 'Created secrets/gateway-token.txt. Keep it private; use its value to connect the web UI.'
