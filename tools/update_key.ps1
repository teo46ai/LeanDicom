# The key that signs updates of LeanDicom. For the project owner, on the owner's computer.
#
#   powershell -ExecutionPolicy Bypass -File tools\update_key.ps1 create
#       Makes a P-256 key in the certificate store of this Windows user and adds the PUBLIC half to
#       crates\lean-update\src\update_keys.txt. Then asks for a backup folder and a password.
#   ... backup            Writes the backup again (a .pfx file, protected by the password).
#   ... restore FILE      Brings the key back from the backup on another computer.
#   ... public            Prints the public half.
#   ... sign FILE         Writes FILE.sig with the key whose public half is in update_keys.txt.
#
# The private key is never printed, never an argument and never written without a password. Keep the
# backup on a disk that is not this computer. Without key and backup, installed versions accept no
# further updates and users must download by hand once.
#
# Changing the key: `create -Another` adds a second line. Publish one version signed with the old
# key that contains both lines, and only then sign with the new one and remove the old line.
param(
    [Parameter(Mandatory = $true)][ValidateSet('create', 'backup', 'restore', 'public', 'sign')][string]$Do,
    [string]$File,
    [switch]$Another
)
$ErrorActionPreference = 'Stop'
$subject = 'CN=LeanDicom update signing'
$store = 'Cert:\CurrentUser\My'
$list = Join-Path $PSScriptRoot '..\crates\lean-update\src\update_keys.txt'

function Get-Hex([byte[]]$Bytes) { -join ($Bytes | ForEach-Object { $_.ToString('x2') }) }
function Get-PublicHalf($Cert) {
    $key = [System.Security.Cryptography.X509Certificates.ECDsaCertificateExtensions]::GetECDsaPublicKey($Cert)
    $q = $key.ExportParameters($false).Q
    (Get-Hex $q.X) + (Get-Hex $q.Y)
}
function Get-Listed { @(Get-Content $list | ForEach-Object { ($_ -split '#')[0].Trim() } | Where-Object { $_ }) }
function Get-Ours { @(Get-ChildItem $store | Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey }) }
function Get-Signer {
    $known = Get-Listed
    # The first listed key this computer has: during a change of keys that is the old one.
    foreach ($line in $known) {
        $hit = Get-Ours | Where-Object { (Get-PublicHalf $_) -eq $line } | Select-Object -First 1
        if ($hit) { return $hit }
    }
    throw 'No private key on this computer belongs to update_keys.txt. Run "create" or "restore".'
}
function Save-Backup($Cert) {
    $folder = (Read-Host 'Folder for the backup, outside the source code (for example a USB drive)').Trim('"', ' ')
    if (-not (Test-Path -LiteralPath $folder -PathType Container)) { throw 'That folder does not exist. Run "backup" again.' }
    $root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
    if ((Resolve-Path -LiteralPath $folder).Path.StartsWith($root, 'OrdinalIgnoreCase')) { throw 'Not inside the source code. Run "backup" again.' }
    $one = Read-Host 'Password for the backup (at least 12 characters)' -AsSecureString
    $two = Read-Host 'The same password again' -AsSecureString
    $plain = { param($s) (New-Object System.Net.NetworkCredential('', $s)).Password }
    if ((& $plain $one) -cne (& $plain $two)) { throw 'The passwords differ. Run "backup" again.' }
    if ((& $plain $one).Length -lt 12) { throw 'The password is too short. Run "backup" again.' }
    $target = Join-Path $folder ('LeanDicom-update-key-{0:yyyyMMdd}.pfx' -f (Get-Date))
    if (Test-Path -LiteralPath $target) { throw "$target already exists; nothing was written." }
    Export-PfxCertificate -Cert $Cert -FilePath $target -Password $one | Out-Null
    Write-Output "Backup written: $target"
}

switch ($Do) {
    'create' {
        if ((Get-Listed).Count -gt 0 -and -not $Another) { throw 'update_keys.txt already has a key; see "Changing the key" in this file.' }
        $cert = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyAlgorithm ECDSA_nistP256 `
            -CurveExport CurveName -KeyUsage DigitalSignature -KeyExportPolicy Exportable `
            -CertStoreLocation $store -NotAfter (Get-Date).AddYears(20)
        $half = Get-PublicHalf $cert
        $line = '{0} # {1:yyyy-MM-dd}' -f $half, (Get-Date)
        [IO.File]::AppendAllText((Resolve-Path $list).Path, $line + "`n")
        Write-Output "Key created. Public half (not secret): $half"
        Save-Backup $cert
    }
    'backup' { Save-Backup (Get-Signer) }
    'restore' {
        $password = Read-Host 'Password of the backup' -AsSecureString
        Import-PfxCertificate -FilePath $File -CertStoreLocation $store -Password $password -Exportable | Out-Null
        Write-Output "Restored: $(Get-PublicHalf (Get-Signer))"
    }
    'public' { Get-PublicHalf (Get-Signer) }
    'sign' {
        $raw = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $File).Path)
        $key = [System.Security.Cryptography.X509Certificates.ECDsaCertificateExtensions]::GetECDsaPrivateKey((Get-Signer))
        $signature = Get-Hex $key.SignData($raw, [System.Security.Cryptography.HashAlgorithmName]::SHA256)
        [IO.File]::WriteAllText((Resolve-Path -LiteralPath $File).Path + '.sig', $signature + "`n")
        Write-Output 'Signed.'
    }
}
