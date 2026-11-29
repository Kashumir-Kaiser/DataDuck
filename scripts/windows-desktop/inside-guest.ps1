$ErrorActionPreference = 'Stop'
Set-Location C:\bench
Start-Transcript -Path C:\bench\bench.log
$code = 1
try {
    powercfg.exe /change standby-timeout-ac 0
    powercfg.exe /change monitor-timeout-ac 0
    $install = Start-Process .\install-python.exe -ArgumentList '/quiet InstallAllUsers=1 TargetDir=C:\Python Include_test=0 Include_launcher=0' -Wait -PassThru
    if ($install.ExitCode) { throw "Python installer returned $($install.ExitCode)" }
    $install = Start-Process .\install-webview.exe -ArgumentList '/silent /install' -Wait -PassThru
    if ($install.ExitCode -and !(Test-Path "${env:ProgramFiles(x86)}\Microsoft\EdgeWebView\Application\*\msedgewebview2.exe")) { throw "WebView2 installer returned $($install.ExitCode)" }
    C:\Python\python.exe -m pip install --no-index --find-links=C:\bench\wheels pywinauto psutil
    if ($LASTEXITCODE) { throw 'Could not install UI instrumentation' }
    C:\Python\python.exe -u scripts\windows-desktop\launcher.py --exe dataduck.exe --benchmark --baseline baseline.exe --output C:\bench\benchmark.json
    if ($LASTEXITCODE) { throw "Measurement exited $LASTEXITCODE" }
    $code=0
} catch { Write-Host $_.Exception.ToString() } finally {
    Stop-Transcript
    Set-Content C:\bench\exit.txt $code
}
