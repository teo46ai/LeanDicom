# TEST: makes a P-256 key in memory, prints its public half and signs every given file (FILE.sig).
# The key is gone when this ends. Used by update_e2e.py; not for releases (tools/update_key.ps1).
param([Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)][string[]]$Files)
$ErrorActionPreference = 'Stop'
$key = [System.Security.Cryptography.ECDsa]::Create([System.Security.Cryptography.ECCurve+NamedCurves]::nistP256)
function Get-Hex([byte[]]$Bytes) { -join ($Bytes | ForEach-Object { $_.ToString('x2') }) }
foreach ($f in $Files) {
    $signature = Get-Hex $key.SignData([IO.File]::ReadAllBytes($f), [System.Security.Cryptography.HashAlgorithmName]::SHA256)
    [IO.File]::WriteAllText($f + '.sig', $signature + "`n")
}
$q = $key.ExportParameters($false).Q
Write-Output ((Get-Hex $q.X) + (Get-Hex $q.Y))
