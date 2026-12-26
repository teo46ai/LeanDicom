# Tests the finished Windows package the way a computer without development tools would run it:
#
#   powershell -ExecutionPolicy Bypass -File tools\windows_package_test.ps1 -Zip PACKAGE.zip [-Samples FOLDER]
#
# The package is unpacked into a new temporary folder. The program runs with a new settings folder and
# with a PATH that names only the Windows folders. The loaded DLLs are listed with the paths they really
# came from. Damaged packages must not start.
#
# -HideRuntime (only on a throw-away GitHub runner) takes the Visual C++ runtime out of the Windows
# folder first, as on a Windows that never had it, and blocks the network for the program.
#
# This is not a test on a clean Windows: the system files, drivers and settings of the computer are used.
param([Parameter(Mandatory)][string]$Zip, [string]$Samples = '', [switch]$HideRuntime)
$ErrorActionPreference = 'Stop'
if ($HideRuntime -and $env:GITHUB_ACTIONS -ne 'true') { throw '-HideRuntime changes the Windows folder; it runs on a GitHub runner only' }
$Zip = (Resolve-Path $Zip).Path
$base = Join-Path ([IO.Path]::GetTempPath()) ('ld-pkg-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory $base | Out-Null
$script:failed = 0
function Test-That([string]$name, [bool]$ok, [string]$more = '') {
    if (-not $ok) { $script:failed++ }
    Write-Output ("{0}  {1}{2}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $(if ($more) { "  ($more)" }))
}
# A missing DLL must end the program with an error code instead of a message box nobody can close.
Add-Type -Namespace Lean -Name Native -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode);'
[void][Lean.Native]::SetErrorMode(0x8003)
$win = $env:SystemRoot
function Start-Package([string]$folder, [string]$arguments) {
    $i = New-Object Diagnostics.ProcessStartInfo (Join-Path $folder 'LeanDicom.exe'), $arguments
    $i.UseShellExecute = $false
    $i.WorkingDirectory = $base
    $keep = 'SystemRoot', 'SystemDrive', 'windir', 'ComSpec', 'NUMBER_OF_PROCESSORS', 'PROCESSOR_ARCHITECTURE', 'OS',
        'ProgramData', 'ProgramFiles', 'USERPROFILE', 'USERNAME', 'COMPUTERNAME', 'PUBLIC', 'ALLUSERSPROFILE'
    foreach ($k in @($i.EnvironmentVariables.Keys)) { if ($keep -notcontains $k) { $i.EnvironmentVariables.Remove($k) } }
    $i.EnvironmentVariables['PATH'] = "$win\System32;$win;$win\System32\Wbem"
    foreach ($k in 'LOCALAPPDATA', 'APPDATA', 'TEMP', 'TMP') {
        $d = Join-Path $base "user\$k"; New-Item -ItemType Directory -Force $d | Out-Null
        $i.EnvironmentVariables[$k] = $d
    }
    [Diagnostics.Process]::Start($i)
}
function Get-Code($p, [int]$seconds) {
    if (-not $p.WaitForExit($seconds * 1000)) { $p.Kill(); $p.WaitForExit(); return 'none (stopped)' }
    '0x{0:X8}' -f $p.ExitCode
}
function New-Copy([string]$name) { $d = Join-Path $base $name; Copy-Item $good $d -Recurse; $d }
$hidden = @()
$rule = $null
try {
    $good = Join-Path $base 'program folder'  # with a space, as people have them
    Expand-Archive $Zip $good
    Write-Output "package: $([IO.Path]::GetFileName($Zip)), $((Get-Item $Zip).Length) bytes, SHA-256 $((Get-FileHash $Zip).Hash.ToLower())"
    $needed = 'LeanDicom.exe', 'vcruntime140.dll', 'LICENSE.txt', 'NOTICE.txt', 'DISCLAIMER.md', 'README.txt', 'THIRD_PARTY_NOTICES.md', 'MICROSOFT-RUNTIME.txt'
    $there = (Get-ChildItem $good).Name
    $gone = @($needed | Where-Object { $there -notcontains $_ -and $there -notcontains ($_ -replace '\.txt$', '') })
    Test-That 'program, runtime file, licenses and notices are in the package' ($gone.Count -eq 0) ($gone -join ', ')
    $s = Get-AuthenticodeSignature (Join-Path $good 'vcruntime140.dll')
    Test-That 'vcruntime140.dll carries a valid Microsoft signature' ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -match 'O=Microsoft Corporation')
    if ($HideRuntime) {
        foreach ($f in Get-ChildItem "$win\System32\vcruntime140*.dll", "$win\System32\msvcp140*.dll") {
            takeown /f $f.FullName | Out-Null; icacls $f.FullName /grant '*S-1-5-32-544:F' | Out-Null
            Rename-Item $f.FullName ($f.Name + '.hidden'); $hidden += $f.FullName
        }
        Test-That 'no Visual C++ runtime left in the Windows folder' (-not (Test-Path "$win\System32\vcruntime140.dll")) "$($hidden.Count) files taken out"
        $rule = New-NetFirewallRule -DisplayName 'LeanDicom package test' -Direction Outbound -Action Block -Program (Join-Path $good 'LeanDicom.exe')
    }

    $p = Start-Package $good '--demo'
    $shown = $false
    for ($n = 0; $n -lt 60 -and -not $p.HasExited -and -not $shown; $n++) { Start-Sleep -Milliseconds 500; $p.Refresh(); $shown = $p.MainWindowHandle -ne 0 }
    Start-Sleep 3
    Test-That 'the window opens' ($shown -and -not $p.HasExited)
    if (-not $p.HasExited) {
        $p.Refresh()
        $modules = @($p.Modules | ForEach-Object FileName)
        $own = @($modules | Where-Object { $_.StartsWith($good, 'OrdinalIgnoreCase') } | ForEach-Object { $_.Substring($good.Length + 1) } | Sort-Object)
        $other = @($modules | Where-Object { -not $_.StartsWith($good, 'OrdinalIgnoreCase') -and -not $_.StartsWith("$win\", 'OrdinalIgnoreCase') })
        Write-Output "$($modules.Count) modules loaded; from the package: $($own -join ', '); from other places: $($other.Count)"
        $other | ForEach-Object { Write-Output "      $_" }
        $runtime = @($modules | Where-Object { [IO.Path]::GetFileName($_) -eq 'vcruntime140.dll' })
        Test-That 'the only vcruntime140.dll in use is the one of the package' ($runtime.Count -eq 1 -and $runtime[0] -eq (Join-Path $good 'vcruntime140.dll'))
        $tools = @($modules | Where-Object { $_ -match 'Microsoft Visual Studio|Windows Kits|\\\.cargo|\\\.rustup|\\target\\|\\Python|\\Git\\|LeanDicom-RS' })
        Test-That 'nothing comes from a folder of a development tool' ($tools.Count -eq 0) ($tools -join ', ')
        Test-That 'nothing comes from outside the package and Windows' ($other.Count -eq 0)
        $net = @(Get-NetTCPConnection -OwningProcess $p.Id -ErrorAction SilentlyContinue)
        Test-That 'no network connection after a normal start' ($net.Count -eq 0)
        # The program asks before it closes. Nobody answers here, so it has to stay open and alive.
        [void]$p.CloseMainWindow(); Start-Sleep 3; $p.Refresh()
        Test-That 'a request to close is answered with a question' (-not $p.HasExited -and $p.Responding)
        if (-not $p.HasExited) { $p.Kill(); $p.WaitForExit() }
    }
    # Cine pauses when its window loses the focus, and nobody keeps the focus on a runner.
    if ($HideRuntime) { Write-Output 'SKIP  self test: clip (needs a window that keeps the focus; run it on a desktop)' }
    foreach ($run in @('grid', 'rle') + $(if (-not $HideRuntime) { 'clip' })) {
        $code = Get-Code (Start-Package $good "--$run-smoke `"$base\$run.json`"") 240
        Test-That "self test: $run" ($code -eq '0x00000000') $code
    }
    if ($Samples) {
        $code = Get-Code (Start-Package $good "--stream-smoke `"$((Resolve-Path $Samples).Path)`" `"$base\stream.json`"") 240
        Test-That 'self test: JPEG-LS and JPEG 2000 samples' ($code -eq '0x00000000') $code
    }

    if ($HideRuntime) {
        $d = New-Copy 'without'; Remove-Item (Join-Path $d 'vcruntime140.dll')
        $code = Get-Code (Start-Package $d '--demo') 20
        Test-That 'without vcruntime140.dll the program does not start' ($code -eq '0xC0000135') $code
    } else {
        Write-Output 'SKIP  start without vcruntime140.dll (this Windows has its own copy; tested on the GitHub runner)'
    }
    foreach ($bad in @(@('vcruntime140.dll', 'cut'), @('LeanDicom.exe', 'cut'))) {
        $d = New-Copy ("bad-" + $bad[0]); $f = Join-Path $d $bad[0]
        $b = [IO.File]::ReadAllBytes($f); [IO.File]::WriteAllBytes($f, $b[0..([int]($b.Length / 3))])
        $code = try { Get-Code (Start-Package $d '--demo') 20 } catch { 'refused by Windows' }
        Test-That "with a cut $($bad[0]) the program does not start" ($code -notin '0x00000000', 'none (stopped)') $code
    }
    $cut = Join-Path $base 'cut.zip'; $b = [IO.File]::ReadAllBytes($Zip); [IO.File]::WriteAllBytes($cut, $b[0..([int]($b.Length / 2))])
    $refused = try { Expand-Archive $cut (Join-Path $base 'cut') -ErrorAction Stop; $false } catch { $true }
    Test-That 'half a download cannot be unpacked' $refused
} finally {
    if ($rule) { $rule | Remove-NetFirewallRule }
    foreach ($f in $hidden) { Rename-Item ($f + '.hidden') ([IO.Path]::GetFileName($f)) }
    if ($base -like '*\ld-pkg-*') { Remove-Item $base -Recurse -Force -ErrorAction SilentlyContinue }
}
Write-Output $(if ($script:failed) { "$script:failed FAILED" } else { 'ALL PASSED' })
exit $(if ($script:failed) { 1 } else { 0 })
