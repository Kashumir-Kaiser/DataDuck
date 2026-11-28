# Run from an interactive Windows user account with Power BI Desktop installed.
# Uses only a newly created synthetic project, never an existing report.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Probe,
    [Parameter(Mandatory)][string]$OutputRoot,
    [string]$Desktop = "$env:ProgramFiles\Microsoft Power BI Desktop\bin\PBIDesktop.exe"
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path $Executable).Path
$probeDll = (Resolve-Path $Probe).Path
if (-not (Test-Path $Desktop -PathType Leaf)) { throw "Desktop executable missing: $Desktop" }
if (Test-Path $OutputRoot) { throw "Choose a fresh output root: $OutputRoot" }
$work = (New-Item -ItemType Directory -Path $OutputRoot).FullName
$diagnostics = New-Item -ItemType Directory (Join-Path $work diagnostics)
$project = Join-Path $work PriceSmoke
$entry = Join-Path $project PriceSmoke.pbip
$fixture = Join-Path $work sales.csv
$shell = New-Object -ComObject WScript.Shell
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$rows = @('Make,Selling_Price,Model_Year')
for ($i=0; $i -lt 16; $i++) {
    $make = @('Ford', 'Toyota')[$i % 2]
    $rows += "$make,$(100 + 10 * $i),$(2000 + $i)"
}
[IO.File]::WriteAllLines($fixture, $rows)
& $exe powerbi export $fixture -o $project
if ($LASTEXITCODE -ne 0) { throw "DataDuck export exited $LASTEXITCODE" }
$currentUser = [Security.Principal.WindowsIdentity]::GetCurrent()
Write-Host "Desktop $((Get-Item $Desktop).VersionInfo.ProductVersion), session $([Diagnostics.Process]::GetCurrentProcess().SessionId), interactive $([Environment]::UserInteractive), system account $($currentUser.IsSystem)"
if ($currentUser.IsSystem) { throw 'Power BI Desktop with WebView2 is unsupported under the Windows SYSTEM account.' }

function Write-Diagnostics($process, $stage) {
    Get-Process -Name PBIDesktop,msmdsrv -ErrorAction SilentlyContinue |
        Select-Object Id,ProcessName,SessionId,MainWindowTitle,Responding |
        Out-File (Join-Path $diagnostics "$stage-processes.txt")
    if ($null -eq $process -or $process.HasExited) { return }
    try {
        Add-Type -AssemblyName System.Drawing
        Add-Type -AssemblyName System.Windows.Forms
        $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bitmap = New-Object System.Drawing.Bitmap $bounds.Width,$bounds.Height
        $g = [System.Drawing.Graphics]::FromImage($bitmap)
        try {
            $g.CopyFromScreen($bounds.Location,[System.Drawing.Point]::Empty,$bounds.Size)
            $bitmap.Save((Join-Path $diagnostics "$stage-screen.png"))
        } finally { $g.Dispose(); $bitmap.Dispose() }
    } catch { Write-Host "Screenshot unavailable: $_" }
    try {
        $cond = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::ProcessIdProperty,$process.Id)
        $windows = [Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$cond)
        foreach ($win in $windows) {
            "WINDOW $($win.Current.Name)" | Out-File (Join-Path $diagnostics "$stage-ui.txt") -Append
            $nodes = $win.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
            $nodes | Select-Object -First 160 | ForEach-Object {
                "$($_.Current.ControlType.ProgrammaticName): $($_.Current.Name)"
            } | Out-File (Join-Path $diagnostics "$stage-ui.txt") -Append
        }
    } catch { Write-Host "UI diagnostics unavailable: $_" }
}

# Ask the Desktop control directly; first-run tooltips can retain keyboard focus.
function Invoke-DesktopButton($window, [string]$label) {
    $byName = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty,$label)
    foreach ($node in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $byName)) {
        if ($node.Current.ControlType -ne [Windows.Automation.ControlType]::Button -or -not $node.Current.IsEnabled -or $node.Current.IsOffscreen) { continue }
        $pattern = $null
        if ($node.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
            Write-Host "Invoking '$label' in $($window.Current.Name)"
            $pattern.Invoke()
            return $true
        }
    }
    return $false
}

function Desktop-Window($process) {
    $process.Refresh()
    if ($process.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Desktop has no main window in this user session.' }
    return [Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
}

function Confirm-SaveOnClose($process) {
    if (-not $process.CloseMainWindow()) { throw 'Desktop refused to close its document window.' }
    $until = (Get-Date).AddMinutes(1)
    while (-not $process.HasExited -and (Get-Date) -lt $until) {
        $cond = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::ProcessIdProperty,$process.Id)
        foreach ($window in [Windows.Automation.AutomationElement]::RootElement.FindAll([Windows.Automation.TreeScope]::Children,$cond)) {
            # Only confirm the save prompt for this disposable project's Desktop process.
            if ($window.Current.Name -match 'Save changes|Microsoft Power BI Desktop') {
                if (Invoke-DesktopButton $window 'Save') { break }
            }
        }
        Start-Sleep -Milliseconds 500
    }
    if (-not $process.HasExited) { throw 'Desktop did not close its synthetic project after saving.' }
}

function Start-Report {
    return Start-Process $Desktop -ArgumentList ('"{0}"' -f $entry) -PassThru
}

function Get-ReportPort($process) {
    $until = (Get-Date).AddMinutes(3)
    while ((Get-Date) -lt $until) {
        if ($process.HasExited) { throw "Desktop exited during open: $($process.ExitCode)" }
        $engines = @(Get-CimInstance Win32_Process -Filter "Name='msmdsrv.exe' AND ParentProcessId=$($process.Id)")
        foreach ($engine in $engines) {
            $ports = @(Get-NetTCPConnection -OwningProcess $engine.ProcessId -State Listen -ErrorAction SilentlyContinue |
                Where-Object { $_.LocalAddress -in @('127.0.0.1', '::1') } | Select-Object -ExpandProperty LocalPort -Unique)
            if ($ports.Count -eq 1) { return $ports[0] }
        }
        Start-Sleep -Seconds 2
    }
    throw "Timed out waiting for the process-local Analysis Services listener for Desktop PID $($process.Id)"
}

function Verify-Model($port,$operation) {
    # The engine can listen before the Desktop client has opened its database.
    $until = (Get-Date).AddMinutes(2)
    $probeLog = Join-Path $diagnostics "probe-$operation.log"
    $probeError = Join-Path $diagnostics "probe-$operation.stderr.log"
    while ((Get-Date) -lt $until) {
        $run = Start-Process dotnet -ArgumentList ('"{0}" {1} {2}' -f $probeDll,$port,$operation) -Wait -PassThru -NoNewWindow -RedirectStandardOutput $probeLog -RedirectStandardError $probeError
        if ($run.ExitCode -eq 0) { Get-Content $probeLog | Write-Host; return }
        Start-Sleep -Seconds 3
    }
    throw ("The live model probe failed: " + (Get-Content -Raw $probeError))
}

$desktopProcess = $null
try {
    $desktopProcess = Start-Report
    $port = Get-ReportPort $desktopProcess
    Verify-Model $port refresh
    Write-Diagnostics $desktopProcess loaded

    # Make a report edit in Desktop so that the document and its model are dirty.
    $window = Desktop-Window $desktopProcess
    if (-not (Invoke-DesktopButton $window 'Text box')) { throw 'The Desktop Insert Text box command is unavailable.' }
    Start-Sleep -Seconds 1
    if ($shell.AppActivate($desktopProcess.Id)) {
        $shell.SendKeys('DataDuck Desktop acceptance')
        $shell.SendKeys('{ESC}')
    }
    if (-not (Invoke-DesktopButton $window 'Save')) { throw 'The Quick Access Save button is unavailable.' }
    $until = (Get-Date).AddMinutes(1)
    $persisted = $false
    while ((Get-Date) -lt $until) {
        $modelFiles = @(Get-ChildItem (Join-Path $project 'PriceSmoke.SemanticModel') -Recurse -File -Include *.tmdl,*.bim)
        if ($modelFiles | Select-String -SimpleMatch 'Desktop acceptance rows' -List) { $persisted = $true; break }
        Start-Sleep -Seconds 1
    }
    if (-not $persisted) {
        Write-Diagnostics $desktopProcess save
        throw 'The Desktop Save command did not write the custom measure to the project.'
    }
    Write-Host 'Desktop persisted the edited model definition.'
    Confirm-SaveOnClose $desktopProcess

    $desktopProcess = Start-Report
    $port = Get-ReportPort $desktopProcess
    Verify-Model $port verify
    Write-Host 'The edited project saved, reopened and returned the expected values.'
} finally {
    Write-Diagnostics $desktopProcess final
    if ($null -ne $desktopProcess -and -not $desktopProcess.HasExited) {
        Stop-Process -Id $desktopProcess.Id -Force
    }
}
