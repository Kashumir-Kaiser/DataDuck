$ErrorActionPreference = 'Stop'
Set-Location C:\bench
function Log([string]$text) { [IO.File]::AppendAllText('C:\bench\status.log', ((Get-Date -Format o)+' '+$text+[Environment]::NewLine)) }
$code = 1
try {
    Log 'Windows 11 guest started'
    powercfg.exe /change standby-timeout-ac 0
    powercfg.exe /change monitor-timeout-ac 0
    $until = (Get-Date).AddMinutes(3)
    while (!(Get-Process explorer -ErrorAction SilentlyContinue) -and (Get-Date) -lt $until) { Start-Sleep 2 }
    $runtime = "${env:ProgramFiles(x86)}\Microsoft\EdgeWebView\Application\*\msedgewebview2.exe"
    if (!(Test-Path $runtime)) {
        Log 'Installing Evergreen runtime from offline installer'
        $install = Start-Process .\install-webview.exe -ArgumentList '/silent /install' -Wait -PassThru
        Log "Evergreen installer exit $($install.ExitCode)"
    }
    if (!(Test-Path $runtime)) { throw 'Evergreen runtime unavailable' }
    Log "Evergreen version $((Get-Item $runtime)[0].VersionInfo.FileVersion)"
    Log 'Benchmark running'
    cmd.exe /d /c "C:\Python\python.exe -u scripts\windows-desktop\launcher.py --exe dataduck.exe --benchmark --baseline baseline.exe --output C:\bench\benchmark.json > C:\bench\driver.log 2>&1"
    if ($LASTEXITCODE) { throw "Python benchmark exited $LASTEXITCODE" }
    $code = 0
} catch { Log $_.Exception.ToString() } finally { Log "Exit $code"; [IO.File]::WriteAllText('C:\bench\exit.txt',[string]$code) }
