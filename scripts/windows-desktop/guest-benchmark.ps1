# Provision an isolated generation-2 benchmark guest from Microsoft's public installation media.
[CmdletBinding()]
param([string]$OutputRoot = "$env:RUNNER_TEMP\guest-metrics")
$ErrorActionPreference = 'Stop'
$work = New-Item -ItemType Directory -Path "$env:RUNNER_TEMP\dd-guest"
$out = New-Item -ItemType Directory -Path $OutputRoot
$repo = (Get-Location).Path
function Run([string]$program, [string[]]$arguments) {
    & $program @arguments
    if ($LASTEXITCODE) { throw "$program exited $LASTEXITCODE" }
}
function Download([string]$url, [string]$path) {
    Run 'curl.exe' @('--fail','--silent','--show-error','--location','--retry','3',$url,'-o',$path)
}
$volume = Join-Path $work 'windows.esd'
$catalog = Join-Path $work 'products.cab'
Download 'https://go.microsoft.com/fwlink?linkid=2156292' $catalog
Run '7z.exe' @('x','-y',"-o$work",$catalog)
[xml]$sources = Get-Content -Raw "$work\products.xml"
$file = $sources.SelectNodes('//*[local-name()="File"]') | Where-Object { $_.LanguageCode -eq 'en-us' -and $_.Architecture -eq 'x64' -and $_.Edition -eq 'Professional' } | Select-Object -First 1
if (!$file -or ([uri]$file.FilePath).Host -ne 'dl.delivery.mp.microsoft.com') { throw 'Windows 11 media unavailable in Microsoft catalog' }
Write-Host "Downloading $($file.FileName) from Microsoft"
Download $file.FilePath $volume
if ((Get-Item $volume).Length -ne [long]$file.Size -or (Get-FileHash $volume -Algorithm SHA1).Hash -ne $file.Sha1) { throw 'Installation media differs from Microsoft catalog' }
$image = Get-WindowsImage -ImagePath $volume | Where-Object ImageName -eq 'Windows 11 Pro' | Select-Object -First 1
if (!$image) { throw 'Windows 11 Pro missing from installation media' }
$guest = "DataDuck-$env:GITHUB_RUN_ID"
$disk = Join-Path $work 'guest.vhdx'
if ((Test-Path W:\) -or (Test-Path S:\)) { throw 'Temporary drive letters already in use' }
New-VHD -Path $disk -Dynamic -SizeBytes 90GB | Out-Null
$device = Mount-VHD $disk -PassThru | Get-Disk
try {
    $device | Initialize-Disk -PartitionStyle GPT
    New-Partition -DiskNumber $device.Number -Size 260MB -DriveLetter S -GptType '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}' | Format-Volume -FileSystem FAT32 -Confirm:$false | Out-Null
    New-Partition -DiskNumber $device.Number -Size 16MB -GptType '{e3c9e316-0b5c-4db8-817d-f92df00215ae}' | Out-Null
    New-Partition -DiskNumber $device.Number -UseMaximumSize -DriveLetter W | Format-Volume -FileSystem NTFS -Confirm:$false | Out-Null
    Write-Host "Installing $($image.ImageName), image $($image.ImageIndex)"
    Run 'dism.exe' @('/Apply-Image',"/ImageFile:$volume","/Index:$($image.ImageIndex)",'/ApplyDir:W:\')
    Run 'bcdboot.exe' @('W:\Windows','/s','S:','/f','UEFI')
    $payload = New-Item -ItemType Directory W:\bench
    Copy-Item bin\dataduck.exe $payload
    if ((Get-FileHash "$payload\dataduck.exe").Hash -ne '179252ede7470cfce50fc76fd80df5e2c828f972e40fbd010336427eada97f1d') { throw 'Unexpected candidate' }
    Download 'https://github.com/Kashumir-Kaiser/DataDuck/releases/download/v0.2.0/dataduck.exe' "$payload\baseline.exe"
    if ((Get-FileHash "$payload\baseline.exe").Hash -ne '3c281de552aad0fb8fe1204953e1579a3520018eb28d933b14fb705ee541ce6c') { throw 'Unexpected v0.2.0 baseline' }
    Copy-Item scripts "$payload\scripts" -Recurse
    Download 'https://www.python.org/ftp/python/3.12.10/python-3.12.10-amd64.exe' "$payload\install-python.exe"
    Download 'https://go.microsoft.com/fwlink/?linkid=2124701' "$payload\install-webview.exe"
    foreach ($installer in Get-ChildItem "$payload\install-*.exe") {
        if ((Get-AuthenticodeSignature $installer.FullName).Status -ne 'Valid') { throw "Invalid installer signature for $installer" }
    }
    Run 'python' @('-m','pip','download','--only-binary=:all:','--python-version','3.12','--platform','win_amd64','--implementation','cp','--abi','cp312','--dest',"$payload\wheels",'pywinauto==0.6.9','psutil==7.1.3')
    $password = [guid]::NewGuid().ToString('N') + 'dD!'
    $cred = [PSCredential]::new('DataDuckVM\Bench',(ConvertTo-SecureString $password -AsPlainText -Force))
    $answer = (Get-Content -Raw scripts/windows-desktop/benchmark-unattend.xml).Replace('GUEST_PASSWORD',$password)
    New-Item W:\Windows\Panther -ItemType Directory -Force | Out-Null
    [IO.File]::WriteAllText('W:\Windows\Panther\unattend.xml',$answer)
} finally { Dismount-VHD $disk }
$vm = New-VM -Name $guest -Generation 2 -MemoryStartupBytes 4GB -VHDPath $disk -Path $work
try {
    Set-VM -VM $vm -AutomaticCheckpointsEnabled $false
    Set-VMProcessor -VM $vm -Count 2
    Set-VMMemory -VM $vm -DynamicMemoryEnabled $false
    Set-VMKeyProtector -VM $vm -NewLocalKeyProtector
    Enable-VMTPM -VM $vm
    Start-VM -VM $vm
    $live = Get-VM $guest
    if ($live.MemoryAssigned -ne 4GB -or $live.DynamicMemoryEnabled) { throw 'Guest physical memory differs from 4 GiB' }
    $live | Select-Object Name,MemoryAssigned,DynamicMemoryEnabled,ProcessorCount | ConvertTo-Json | Set-Content "$out\guest.json"
    $end = (Get-Date).AddHours(5)
    $bootLimit = (Get-Date).AddMinutes(20)
    $started = $false
    $last = ''
    while ((Get-Date) -lt $end) {
        Start-Sleep -Seconds 20
        $s = New-PSSession -VMName $guest -Credential $cred -ErrorAction SilentlyContinue
        if ($s) {
            try {
                $status = Invoke-Command -Session $s { [pscustomobject]@{
                    log = (Get-Content C:\bench\bench.log -Tail 2 -ErrorAction SilentlyContinue) -join ' '
                    done = Test-Path C:\bench\exit.txt
                    started = Test-Path C:\bench\bench.log
                }}
                if ($status.started) { $started = $true }
                if ($status.log -and $last -ne $status.log) { $last=$status.log; Write-Host $last }
                if ($status.done) {
                    Copy-Item -FromSession $s -Path C:\bench\*.json,C:\bench\bench.log,C:\bench\exit.txt -Destination $out
                    if ((Get-Content "$out\exit.txt") -ne '0' -or !(Test-Path "$out\benchmark.json")) { throw 'Guest benchmark failed' }
                    return
                }
            } finally { Remove-PSSession $s }
        }
        if (!$started -and (Get-Date) -gt $bootLimit) { throw 'Windows guest did not start the interactive benchmark' }
    }
    throw 'Windows guest time limit reached'
} finally {
    Stop-VM -VM $vm -TurnOff -Force -ErrorAction SilentlyContinue
    Remove-VM -VM $vm -Force
    Mount-VHD $disk -ReadOnly -PassThru | Out-Null
    try {
        $v = Get-DiskImage -ImagePath $disk | Get-Disk | Get-Partition | Get-Volume | Where-Object FileSystem -eq NTFS | Select-Object -First 1
        if ($v.DriveLetter) {
            $os = "$($v.DriveLetter):"
            foreach ($p in @('bench\bench.log','bench\benchmark.json','Windows\Panther\setuperr.log','Windows\Panther\UnattendGC\setuperr.log')) {
                if (Test-Path "$os\$p") { Copy-Item "$os\$p" "$out\$($p.Replace('\','-'))" }
            }
        }
    } finally { Dismount-VHD $disk }
}
