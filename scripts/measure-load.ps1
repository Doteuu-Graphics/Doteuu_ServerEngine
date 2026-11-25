# 부하 측정 (M2.6-7): 프로세스의 CPU·메모리·디스크 쓰기를 1초마다 기록하고 요약한다.
#
#   powershell -ExecutionPolicy Bypass -File scripts/measure-load.ps1 -ProcessId <엔진 PID> -Seconds 60 -Csv out.csv
#
# - CPU는 작업 관리자와 같이 "PC 전체 대비 %"다 (논리 프로세서 수로 나눔).
#   Windows의 프로세스 CPU 시간은 약 15.6ms 타이머 단위로 집계돼 짧게 일하는 프로세스를 놓치므로,
#   실제 실행한 CPU 사이클(QueryProcessCycleTime)을 프로세서 기준 클럭으로 나눠 계산한다.
# - 메모리는 전용 바이트(Private Bytes), 디스크는 프로세스가 쓴 바이트(WriteTransferCount)다.
# - -Label로 시나리오 이름을 붙이면 요약 줄에 함께 나온다.
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [int]$Seconds = 60,
    [string]$Csv = "",
    [string]$Label = "measure"
)

$ErrorActionPreference = "Stop"
$cpus = [Environment]::ProcessorCount
$hz = [double](Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed * 1e6

if (-not ("DseCycles" -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class DseCycles {
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);
    public static ulong Read(int pid) {
        IntPtr h = OpenProcess(0x1000, false, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if (h == IntPtr.Zero) throw new InvalidOperationException("cannot open process");
        try {
            ulong cycles;
            if (!QueryProcessCycleTime(h, out cycles)) throw new InvalidOperationException("cannot read cycles");
            return cycles;
        } finally { CloseHandle(h); }
    }
}
"@
}

function Read-Sample {
    $p = Get-Process -Id $ProcessId
    $w = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId"
    [pscustomobject]@{
        At      = [DateTime]::UtcNow
        Cycles  = [double][DseCycles]::Read($ProcessId)
        Private = $p.PrivateMemorySize64
        Written = [int64]$w.WriteTransferCount
    }
}

function Get-Percent($from, $to) {
    ($to.Cycles - $from.Cycles) / $hz / ($to.At - $from.At).TotalSeconds / $cpus * 100
}

$rows = New-Object System.Collections.Generic.List[object]
$prev = Read-Sample
$first = $prev
for ($i = 0; $i -lt $Seconds; $i++) {
    Start-Sleep -Milliseconds 1000
    $now = Read-Sample
    $wall = ($now.At - $prev.At).TotalSeconds
    $rows.Add([pscustomobject]@{
        Second     = $i + 1
        CpuPercent = [math]::Round((Get-Percent $prev $now), 4)
        PrivateMB  = [math]::Round($now.Private / 1MB, 1)
        WriteKBps  = [math]::Round(($now.Written - $prev.Written) / $wall / 1KB, 1)
    })
    $prev = $now
}

if ($Csv) { $rows | Export-Csv -Path $Csv -NoTypeInformation -Encoding UTF8 }

$wall = ($prev.At - $first.At).TotalSeconds
$avgCpu = Get-Percent $first $prev
$maxCpu = ($rows | Measure-Object CpuPercent -Maximum).Maximum
$avgMem = ($rows | Measure-Object PrivateMB -Average).Average
$maxMem = ($rows | Measure-Object PrivateMB -Maximum).Maximum
$writeKBps = ($prev.Written - $first.Written) / $wall / 1KB
"{0}: CPU avg {1:N4}% max {2:N4}% | private avg {3:N1} MB max {4:N1} MB | write {5:N1} KB/s ({6} s, {7} CPUs)" -f `
    $Label, $avgCpu, $maxCpu, $avgMem, $maxMem, $writeKBps, [math]::Round($wall), $cpus
