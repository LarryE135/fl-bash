<#
.SYNOPSIS
  flash-sh 题目集（winsuite）运行器：兼容 Windows PowerShell 5.1 与 PowerShell 7，不依赖 Python。

.DESCRIPTION
  每道题是 cases\<类别>\<题名>.sh（可附 .stdin），预期输出 .out 由 Linux 上的 GNU bash 5.2 生成，
  题头注释写着 @category / @exit / @platform / @refdiff / @timeout。
  两种对照：
    -Mode out  （默认）把 flash-sh 的 stdout+退出码 与 .out/@exit 比；找到 Git Bash 时也给 Git Bash 打一份分作参照。
    -Mode ref  把 flash-sh 与参照 shell（-Ref gitbash|niubash|wsl|<路径>）逐题直接比；@refdiff 标了该参照的题算“已知差异”。
  另带性能题（bench\*.sh），每项跑 N 次取中位数（-BenchN，默认 5）。
  结果：控制台摘要 + report.html（单文件）+ report.json，写在 -OutDir（默认 .\results\<时间>）。

.EXAMPLE
  .\run.ps1                                  # 自动找 flash-sh.exe 和 Git Bash，跑全部题 + 性能
  .\run.ps1 -FlashSh D:\x\flash-sh.exe -NoBench
  .\run.ps1 -Mode ref -Ref gitbash -Only printf
  .\run.ps1 -BenchOnly -BenchN 9
#>
[CmdletBinding()]
param(
  [string]$FlashSh = '',
  [ValidateSet('out', 'ref')][string]$Mode = 'out',
  [string]$Ref = 'gitbash',
  [string]$GitBash = '',
  [string]$Niubash = '',
  [switch]$Wsl,
  [string]$Only = '',
  [int]$Jobs = 0,
  [int]$TimeoutSec = 0,
  [switch]$NoBench,
  [switch]$BenchOnly,
  [int]$BenchN = 5,
  [switch]$NoRefScore,
  [string]$OutDir = '',
  [switch]$NoOpen
)

$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false) } catch { }
# Windows PowerShell 5.1 (.NET Framework) writes the stdin StreamWriter's encoding preamble (a UTF-8 BOM)
# when that writer is closed, i.e. AFTER the case's input. With a BOM-less input encoding nothing is added.
try { [Console]::InputEncoding = New-Object System.Text.UTF8Encoding($false) } catch { }
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$CasesDir = Join-Path $Here 'cases'
$BenchDir = Join-Path $Here 'bench'
$Utf8 = New-Object System.Text.UTF8Encoding($false)
if ($Jobs -le 0) { $Jobs = [Math]::Max(2, [Math]::Min(8, [int]$env:NUMBER_OF_PROCESSORS)) }
if (-not $OutDir) { $OutDir = Join-Path (Join-Path $Here 'results') (Get-Date -Format 'yyyyMMdd-HHmmss') }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Say([string]$s, [string]$color = '') {
  if ($color) { Write-Host $s -ForegroundColor $color } else { Write-Host $s }
}

# ------------------------------------------------------------------ 查找各个 shell
function Find-FlashSh {
  if ($FlashSh) {
    if (Test-Path -LiteralPath $FlashSh) { return (Resolve-Path -LiteralPath $FlashSh).Path }
    throw "找不到 -FlashSh 指定的文件：$FlashSh"
  }
  $cands = @(
    (Join-Path $Here 'flash-sh.exe'),
    (Join-Path (Join-Path $Here 'bin') 'flash-sh.exe'),
    (Join-Path (Split-Path -Parent $Here) 'flash-sh.exe')
  )
  if ($env:DSH_FLASH_SH_BIN) { $cands += $env:DSH_FLASH_SH_BIN }
  if ($env:APPDATA) {
    $cands += (Join-Path $env:APPDATA 'npm\node_modules\dsh-flash-presets\vendor\win32-x64\flash-sh.exe')
    $cands += (Join-Path $env:APPDATA 'npm\node_modules\dsh-flash-presets\vendor\flash-sh\win32-x64\flash-sh.exe')
  }
  foreach ($c in $cands) { if ($c -and (Test-Path -LiteralPath $c)) { return (Resolve-Path -LiteralPath $c).Path } }
  # DSH 插件 vendor 路径：$env:DSH_HOME 或 ~\.dsh 下的 node_modules\dsh-flash-presets\vendor\win32-x64\flash-sh.exe
  $homes = @()
  if ($env:DSH_HOME) { $homes += $env:DSH_HOME }
  if ($env:USERPROFILE) { $homes += (Join-Path $env:USERPROFILE '.dsh') }
  foreach ($h in $homes) {
    if (-not (Test-Path -LiteralPath $h)) { continue }
    $hit = Get-ChildItem -LiteralPath $h -Recurse -Filter 'flash-sh.exe' -ErrorAction SilentlyContinue |
      Where-Object { $_.FullName -like '*vendor*win32-x64*' } | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($hit) { return $hit.FullName }
  }
  return $null
}

function Find-GitBash {
  if ($GitBash) { if (Test-Path -LiteralPath $GitBash) { return (Resolve-Path -LiteralPath $GitBash).Path } else { throw "找不到 -GitBash：$GitBash" } }
  $cands = @()
  if ($env:ProgramFiles) { $cands += (Join-Path $env:ProgramFiles 'Git\bin\bash.exe') }
  if (${env:ProgramFiles(x86)}) { $cands += (Join-Path ${env:ProgramFiles(x86)} 'Git\bin\bash.exe') }
  if ($env:LOCALAPPDATA) { $cands += (Join-Path $env:LOCALAPPDATA 'Programs\Git\bin\bash.exe') }
  foreach ($k in @('HKLM:\SOFTWARE\GitForWindows', 'HKCU:\SOFTWARE\GitForWindows')) {
    try { $ip = (Get-ItemProperty -Path $k -ErrorAction Stop).InstallPath; if ($ip) { $cands += (Join-Path $ip 'bin\bash.exe') } } catch { }
  }
  $git = Get-Command git.exe -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($git) { $cands += (Join-Path (Split-Path -Parent (Split-Path -Parent $git.Source)) 'bin\bash.exe') }
  foreach ($c in $cands) { if ($c -and (Test-Path -LiteralPath $c)) { return (Resolve-Path -LiteralPath $c).Path } }
  return $null
}

function Find-Niubash {
  if ($Niubash) { if (Test-Path -LiteralPath $Niubash) { return (Resolve-Path -LiteralPath $Niubash).Path } else { throw "找不到 -Niubash：$Niubash" } }
  foreach ($n in @('niu.exe', 'niubash.exe')) {
    $c = Get-Command $n -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($c) { return $c.Source }
  }
  foreach ($c in @((Join-Path $Here 'niubash\niu.exe'), (Join-Path $Here 'niu.exe'))) { if (Test-Path -LiteralPath $c) { return $c } }
  return $null
}

function Find-Wsl {
  if (-not $Wsl) { return $null }
  $c = Get-Command wsl.exe -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($c) { return $c.Source }
  return $null
}

# ------------------------------------------------------------------ 题目
function Read-Meta([string]$path) {
  $m = @{ category = ''; exit = '0'; platform = 'any'; refdiff = @(); timeout = 10 }
  foreach ($line in [IO.File]::ReadAllLines($path, $Utf8)) {
    if (-not $line.StartsWith('# @')) { break }
    $kv = $line.Substring(3).Split([char[]]@(':'), 2)
    $k = $kv[0].Trim(); $v = ''
    if ($kv.Count -gt 1) { $v = $kv[1].Trim() }
    if ($k -eq 'refdiff') { $m.refdiff += $v } elseif ($k -eq 'timeout') { $m.timeout = [int]$v } else { $m[$k] = $v }
  }
  return $m
}

function Get-Cases {
  $list = @()
  $files = Get-ChildItem -LiteralPath $CasesDir -Recurse -Filter '*.sh' | Sort-Object FullName
  foreach ($f in $files) {
    $id = $f.FullName.Substring($CasesDir.Length + 1).Replace('\', '/')
    $id = $id.Substring(0, $id.Length - 3)
    if ($Only -and -not $id.StartsWith($Only)) { continue }
    $m = Read-Meta $f.FullName
    if ($m.platform -eq 'linux') { continue }
    if ($m.platform -eq 'windows' -and $script:NotWindows) { continue }
    $base = $f.FullName.Substring(0, $f.FullName.Length - 3)
    $stdin = $null
    if (Test-Path -LiteralPath ($base + '.stdin')) { $stdin = [IO.File]::ReadAllBytes($base + '.stdin') }
    $exp = [byte[]]@()
    if (Test-Path -LiteralPath ($base + '.out')) { $exp = [IO.File]::ReadAllBytes($base + '.out') }
    $to = $m.timeout
    if ($TimeoutSec -gt 0) { $to = $TimeoutSec }
    $list += [pscustomobject]@{ Id = $id; Path = $f.FullName; Category = $m.category; Exit = [string]$m.exit; Platform = $m.platform;
      RefDiff = $m.refdiff; Timeout = $to; Stdin = $stdin; Expected = $exp }
  }
  return $list
}

# ------------------------------------------------------------------ 进程
$script:TempRoot = Join-Path ([IO.Path]::GetTempPath()) ('fsh-ws-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $script:TempRoot | Out-Null
$script:Seq = 0
$script:NotWindows = ($PSVersionTable.PSEdition -eq 'Core' -and -not $IsWindows)   # 在 Linux/macOS 的 pwsh 上自测时跳过 windows 题

function To-WslPath([string]$p) {
  $d = $p.Substring(0, 1).ToLower()
  return '/mnt/' + $d + $p.Substring(2).Replace('\', '/')
}

function New-Sandbox([string]$scriptPath) {
  $script:Seq++
  $root = Join-Path $script:TempRoot ([string]$script:Seq)
  foreach ($d in @('home', 'work')) { New-Item -ItemType Directory -Force -Path (Join-Path $root $d) | Out-Null }
  $sp = Join-Path $root 'case.sh'
  Copy-Item -LiteralPath $scriptPath -Destination $sp
  return [pscustomobject]@{ Root = $root; Script = $sp; Work = (Join-Path $root 'work'); Home = (Join-Path $root 'home') }
}

function Start-Shell($shell, $box, [byte[]]$stdin) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  if ($shell.Kind -eq 'wsl') {
    $psi.FileName = $shell.Exe
    $psi.Arguments = '-e bash "' + (To-WslPath $box.Script) + '"'
    $psi.EnvironmentVariables['WSLENV'] = 'LC_ALL:LANG:TZ'
  } else {
    $psi.FileName = $shell.Exe
    $psi.Arguments = '"' + $box.Script + '"'
    $psi.EnvironmentVariables['HOME'] = $box.Home
  }
  $psi.WorkingDirectory = $box.Work
  $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.EnvironmentVariables['LC_ALL'] = 'C.UTF-8'
  $psi.EnvironmentVariables['LANG'] = 'C.UTF-8'
  $psi.EnvironmentVariables['TZ'] = 'UTC'
  $psi.EnvironmentVariables['TERM'] = 'dumb'
  $psi.EnvironmentVariables['GIT_CONFIG_NOSYSTEM'] = '1'
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $p = [Diagnostics.Process]::Start($psi)
  $o = New-Object IO.MemoryStream
  $e = New-Object IO.MemoryStream
  $to = $p.StandardOutput.BaseStream.CopyToAsync($o)
  $te = $p.StandardError.BaseStream.CopyToAsync($e)
  try {
    # belt and braces for 5.1: mark the preamble as written so Close() cannot append a BOM
    foreach ($fn in @('haveWrittenPreamble', '_haveWrittenPreamble')) {
      $fi = $p.StandardInput.GetType().GetField($fn, [Reflection.BindingFlags]'NonPublic,Instance')
      if ($fi) { $fi.SetValue($p.StandardInput, $true) }
    }
    if ($stdin -and $stdin.Length -gt 0) { $p.StandardInput.BaseStream.Write($stdin, 0, $stdin.Length) }
    $p.StandardInput.Close()
  } catch { }
  return [pscustomobject]@{ P = $p; Out = $o; Err = $e; TOut = $to; TErr = $te; SW = $sw; ExitedAt = $null; Done = $false;
    Result = $null; Box = $box }
}

function Kill-Tree($p) {
  try { & taskkill.exe /T /F /PID $p.Id 2>&1 | Out-Null } catch { }
  try { if (-not $p.HasExited) { $p.Kill() } } catch { }
}

# 推进一个运行中的进程；结束时填 Result（Out=字节，Code=退出码或 'TIMEOUT'）
function Step-Run($r, [int]$timeoutSec) {
  if ($r.Done) { return $true }
  $ms = $r.SW.ElapsedMilliseconds
  if ($r.P.HasExited) {
    if (-not $r.ExitedAt) { $r.ExitedAt = $ms }
    # 后台孙进程可能还占着管道：退出后最多再等 2 秒读完输出
    if (($r.TOut.IsCompleted -and $r.TErr.IsCompleted) -or ($ms - $r.ExitedAt) -gt 2000) {
      $r.Result = [pscustomobject]@{ Out = $r.Out.ToArray(); Err = $r.Err.ToArray(); Code = [string]$r.P.ExitCode; Ms = $r.ExitedAt }
      $r.Done = $true
    }
  } elseif ($ms -gt ($timeoutSec * 1000)) {
    Kill-Tree $r.P
    Start-Sleep -Milliseconds 100
    $r.Result = [pscustomobject]@{ Out = $r.Out.ToArray(); Err = $r.Err.ToArray(); Code = 'TIMEOUT'; Ms = $ms }
    $r.Done = $true
  }
  if ($r.Done) {
    try { $r.P.Dispose() } catch { }
    try { Remove-Item -LiteralPath $r.Box.Root -Recurse -Force -ErrorAction SilentlyContinue } catch { }
  }
  return $r.Done
}

function Bytes-Equal([byte[]]$a, [byte[]]$b) {
  if ($a.Length -ne $b.Length) { return $false }
  return ([Convert]::ToBase64String($a) -eq [Convert]::ToBase64String($b))
}

function Make-Diff([byte[]]$exp, [byte[]]$act, [string]$expCode, [string]$actCode, [string]$labelA, [string]$labelB) {
  $a = $Utf8.GetString($exp).Replace("`r", '\r').Split("`n")
  $b = $Utf8.GetString($act).Replace("`r", '\r').Split("`n")
  $i = 0
  while ($i -lt $a.Length -and $i -lt $b.Length -and $a[$i] -eq $b[$i]) { $i++ }
  $ja = $a.Length - 1; $jb = $b.Length - 1
  while ($ja -ge $i -and $jb -ge $i -and $a[$ja] -eq $b[$jb]) { $ja--; $jb-- }
  $sb = New-Object Text.StringBuilder
  [void]$sb.AppendLine("--- $labelA")
  [void]$sb.AppendLine("+++ $labelB")
  [void]$sb.AppendLine("@@ 第 $($i + 1) 行起 @@")
  $s = [Math]::Max(0, $i - 2)
  for ($k = $s; $k -lt $i; $k++) { [void]$sb.AppendLine(' ' + $a[$k]) }
  $n = 0
  for ($k = $i; $k -le $ja -and $n -lt 30; $k++, $n++) { [void]$sb.AppendLine('-' + $a[$k]) }
  if (($ja - $i + 1) -gt 30) { [void]$sb.AppendLine("-...（另有 $($ja - $i + 1 - 30) 行）") }
  $n = 0
  for ($k = $i; $k -le $jb -and $n -lt 30; $k++, $n++) { [void]$sb.AppendLine('+' + $b[$k]) }
  if (($jb - $i + 1) -gt 30) { [void]$sb.AppendLine("+...（另有 $($jb - $i + 1 - 30) 行）") }
  if ($expCode -ne $actCode) { [void]$sb.AppendLine("退出码：预期 $expCode，实际 $actCode") }
  return $sb.ToString()
}

# 并发跑一批任务：每个任务 = @{ Case=..; Shell=.. }，返回同序的结果
function Run-Batch($tasks, [string]$title) {
  $results = New-Object 'object[]' $tasks.Count
  $running = New-Object System.Collections.ArrayList
  $next = 0; $done = 0; $lastPct = -1
  while ($done -lt $tasks.Count) {
    while ($running.Count -lt $Jobs -and $next -lt $tasks.Count) {
      $t = $tasks[$next]
      $box = New-Sandbox $t.Case.Path
      try { $r = Start-Shell $t.Shell $box $t.Case.Stdin }
      catch {
        $results[$next] = [pscustomobject]@{ Out = [byte[]]@(); Err = $Utf8.GetBytes([string]$_); Code = 'START-FAILED'; Ms = 0 }
        $done++; $next++; continue
      }
      $r | Add-Member -NotePropertyName Index -NotePropertyValue $next
      $r | Add-Member -NotePropertyName TimeoutSec -NotePropertyValue $t.Case.Timeout
      [void]$running.Add($r); $next++
    }
    $finished = @()
    foreach ($r in $running) { if (Step-Run $r $r.TimeoutSec) { $finished += $r } }
    foreach ($r in $finished) { $results[$r.Index] = $r.Result; [void]$running.Remove($r); $done++ }
    if ($finished.Count -eq 0) { Start-Sleep -Milliseconds 5 }
    $pct = [int](100 * $done / [Math]::Max(1, $tasks.Count))
    if ($pct -ne $lastPct -and ($pct % 10) -eq 0) { Say ("  {0} {1}%（{2}/{3}）" -f $title, $pct, $done, $tasks.Count); $lastPct = $pct }
  }
  return , $results
}

# ------------------------------------------------------------------ 版本与环境
function Shell-Version($shell) {
  try {
    if ($shell.Kind -eq 'wsl') { $v = & $shell.Exe -e bash -c 'echo $BASH_VERSION' 2>$null }
    elseif ($shell.Kind -eq 'flash') { $v = & $shell.Exe --version 2>$null | Select-Object -First 1 }
    else { $v = & $shell.Exe -c 'echo ${BASH_VERSION:-unknown}' 2>$null | Select-Object -First 1 }
    return ([string]$v).Trim()
  } catch { return '?' }
}

function Get-EnvInfo($shells) {
  $os = $null; $cpu = $null
  try { $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop } catch { try { $os = Get-WmiObject Win32_OperatingSystem } catch { } }
  try { $cpu = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1 } catch { try { $cpu = Get-WmiObject Win32_Processor | Select-Object -First 1 } catch { } }
  $info = [ordered]@{
    windows    = $(if ($os) { "$($os.Caption) $($os.Version) (build $($os.BuildNumber))" } else { [Environment]::OSVersion.VersionString })
    cpu        = $(if ($cpu) { "$($cpu.Name.Trim()) / $($cpu.NumberOfCores) 核 $($cpu.NumberOfLogicalProcessors) 线程" } else { $env:PROCESSOR_IDENTIFIER })
    powershell = "$($PSVersionTable.PSEdition) $($PSVersionTable.PSVersion)"
    time       = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss zzz')
    machine    = $env:COMPUTERNAME
    shells     = [ordered]@{}
  }
  foreach ($s in $shells) { $info.shells[$s.Label] = [ordered]@{ path = $s.Exe; version = (Shell-Version $s) } }
  return $info
}

# ------------------------------------------------------------------ 主流程
$flash = Find-FlashSh
if (-not $flash) {
  Say '✖ 找不到 flash-sh.exe。把它放到 run.ps1 同目录，或用 -FlashSh <路径> 指定。' Red
  exit 2
}
$shells = @([pscustomobject]@{ Label = 'flash-sh'; Exe = $flash; Kind = 'flash' })
$gb = Find-GitBash
if ($gb) { $shells += [pscustomobject]@{ Label = 'gitbash'; Exe = $gb; Kind = 'bash' } }
$nb = Find-Niubash
if ($nb) { $shells += [pscustomobject]@{ Label = 'niubash'; Exe = $nb; Kind = 'bash' } }
$ws = Find-Wsl
if ($ws) { $shells += [pscustomobject]@{ Label = 'wsl'; Exe = $ws; Kind = 'wsl' } }

Say '== flash-sh 题目集 ==' Cyan
foreach ($s in $shells) { Say ("  {0,-9} {1}" -f $s.Label, $s.Exe) }
if (-not $gb) { Say '  （没找到 Git Bash：只和 .out 比，不打参照分，性能表也没有 Git Bash 列）' Yellow }
$envInfo = Get-EnvInfo $shells
Say ("  Windows：{0}" -f $envInfo.windows)
Say ("  CPU：{0}；PowerShell {1}；并发 {2}" -f $envInfo.cpu, $envInfo.powershell, $Jobs)

$report = [ordered]@{ suite = 'flash-sh winsuite'; mode = $Mode; env = $envInfo; summary = [ordered]@{}; categories = [ordered]@{};
  failures = @(); refScore = $null; bench = $null }

$cases = @()
if (-not $BenchOnly) {
  $cases = Get-Cases
  Say ("  题目：{0} 道（{1}）" -f $cases.Count, $(if ($Mode -eq 'out') { '与 .out 比' } else { "与参照 shell $Ref 比" }))
}

$failures = New-Object System.Collections.ArrayList
$cats = [ordered]@{}
if ($cases.Count -gt 0) {
  $flashShell = $shells[0]
  $tasks = @(); foreach ($c in $cases) { $tasks += @{ Case = $c; Shell = $flashShell } }
  $fr = Run-Batch $tasks 'flash-sh'
  $refShell = $null; $rr = $null
  if ($Mode -eq 'ref') {
    $refShell = $shells | Where-Object { $_.Label -eq $Ref } | Select-Object -First 1
    if (-not $refShell -and (Test-Path -LiteralPath $Ref)) { $refShell = [pscustomobject]@{ Label = 'ref'; Exe = (Resolve-Path -LiteralPath $Ref).Path; Kind = 'bash' } }
    if (-not $refShell) { Say "✖ 找不到参照 shell：$Ref" Red; exit 2 }
  } elseif ($gb -and -not $NoRefScore) {
    $refShell = $shells | Where-Object { $_.Label -eq 'gitbash' } | Select-Object -First 1
  }
  if ($refShell) {
    $tasks = @(); foreach ($c in $cases) { $tasks += @{ Case = $c; Shell = $refShell } }
    $rr = Run-Batch $tasks $refShell.Label
  }
  $pass = 0; $known = 0; $refPass = 0; $refCats = [ordered]@{}
  for ($i = 0; $i -lt $cases.Count; $i++) {
    $c = $cases[$i]; $f = $fr[$i]
    if (-not $cats.Contains($c.Category)) { $cats[$c.Category] = [ordered]@{ total = 0; passed = 0; known = 0; failed = @() } }
    $cat = $cats[$c.Category]; $cat.total++
    $refTag = ''
    if ($Mode -eq 'out') {
      $ok = (Bytes-Equal $f.Out $c.Expected) -and ($f.Code -eq $c.Exit)
      $diff = ''
      if (-not $ok) { $diff = Make-Diff $c.Expected $f.Out $c.Exit $f.Code '预期 (.out, bash 5.2)' 'flash-sh' }
      if ($rr) {
        $g = $rr[$i]
        $gok = (Bytes-Equal $g.Out $c.Expected) -and ($g.Code -eq $c.Exit)
        if (-not $refCats.Contains($c.Category)) { $refCats[$c.Category] = [ordered]@{ total = 0; passed = 0 } }
        $refCats[$c.Category].total++
        if ($gok) { $refPass++; $refCats[$c.Category].passed++ }
      }
    } else {
      $g = $rr[$i]
      $ok = (Bytes-Equal $f.Out $g.Out) -and ($f.Code -eq $g.Code)
      $diff = ''
      if (-not $ok) {
        $diff = Make-Diff $g.Out $f.Out $g.Code $f.Code $refShell.Label 'flash-sh'
        foreach ($rd in $c.RefDiff) { if ($rd.StartsWith($refShell.Label + ':')) { $refTag = $rd } }
      }
    }
    if ($ok) { $pass++; $cat.passed++ }
    elseif ($refTag) { $known++; $cat.known++ }
    else {
      $cat.failed += $c.Id
      $errText = $Utf8.GetString($f.Err)
      if ($errText.Length -gt 600) { $errText = $errText.Substring(0, 600) }
      [void]$failures.Add([ordered]@{ id = $c.Id; category = $c.Category; exit = $c.Exit; got = $f.Code; ms = $f.Ms; diff = $diff; stderr = $errText;
        refdiff = $c.RefDiff })
    }
  }
  $total = $cases.Count
  $report.summary = [ordered]@{ total = $total; passed = $pass; knownDiff = $known; failed = $total - $pass - $known;
    passRate = [Math]::Round(100.0 * $pass / [Math]::Max(1, $total), 1) }
  $report.categories = $cats
  $report.failures = $failures.ToArray()
  if ($rr -and $Mode -eq 'out') {
    $report.refScore = [ordered]@{ shell = $refShell.Label; passed = $refPass; total = $total; categories = $refCats }
  }
  Say ''
  Say ("通过 {0}/{1}（{2}%）{3}" -f $pass, $total, $report.summary.passRate, $(if ($known) { "，已知参照差异 $known" } else { '' })) $(if ($pass -eq $total) { 'Green' } else { 'Yellow' })
  if ($report.refScore) { Say ("参照：{0} 与 .out 一致 {1}/{2}" -f $refShell.Label, $refPass, $total) }
  foreach ($k in $cats.Keys) {
    $v = $cats[$k]
    $line = "  {0,-14} {1,4}/{2,-4}" -f $k, $v.passed, $v.total
    if ($v.failed.Count -gt 0) { $line += '  失败：' + (($v.failed | ForEach-Object { $_.Split('/')[1] }) -join ' ') }
    Say $line $(if ($v.passed + $v.known -eq $v.total) { '' } else { 'Yellow' })
  }
}

# ------------------------------------------------------------------ 性能
function Run-Bench {
  $files = @(Get-ChildItem -LiteralPath $BenchDir -Filter '*.sh' | Sort-Object Name)
  $hasGit = [bool](Get-Command git.exe -ErrorAction SilentlyContinue)
  $rows = @()
  Say ''
  Say ("== 性能（每项 {0} 次取中位数，毫秒）==" -f $BenchN) Cyan
  foreach ($bf in $files) {
    $m = Read-Meta $bf.FullName
    $name = $bf.BaseName
    $row = [ordered]@{ name = $name; desc = $m.category; ms = [ordered]@{}; rc = [ordered]@{} }
    $needs = ''
    foreach ($line in [IO.File]::ReadAllLines($bf.FullName, $Utf8)) { if ($line.StartsWith('# @needs:')) { $needs = $line.Substring(9).Trim() } }
    foreach ($s in $shells) {
      if ($needs -eq 'git' -and -not $hasGit -and $s.Kind -ne 'wsl') { $row.ms[$s.Label] = $null; continue }
      $times = @(); $rc = ''
      for ($k = 0; $k -lt $BenchN; $k++) {
        $box = New-Sandbox $bf.FullName
        $r = Start-Shell $s $box $null
        $exited = $r.P.WaitForExit(300000)
        $ms = $r.SW.Elapsed.TotalMilliseconds
        while (-not (Step-Run $r 300)) { Start-Sleep -Milliseconds 2 }
        if (-not $exited) { $ms = $null }
        $times += [double]$ms; $rc = $r.Result.Code
      }
      $sorted = $times | Sort-Object
      $med = $sorted[[int][Math]::Floor(($sorted.Count - 1) / 2)]
      if (($sorted.Count % 2) -eq 0) { $med = ($sorted[$sorted.Count / 2 - 1] + $sorted[$sorted.Count / 2]) / 2 }
      $row.ms[$s.Label] = [Math]::Round($med, 1); $row.rc[$s.Label] = $rc
    }
    $cells = @(); foreach ($s in $shells) { $cells += ("{0}={1}" -f $s.Label, $row.ms[$s.Label]) }
    Say ("  {0,-18} {1}" -f $name, ($cells -join '  '))
    $rows += $row
  }
  return , $rows
}
if (-not $NoBench -and (Test-Path -LiteralPath $BenchDir)) { $report.bench = [ordered]@{ n = $BenchN; shells = @($shells | ForEach-Object { $_.Label }); rows = (Run-Bench) } }

# ------------------------------------------------------------------ 报告
function HtmlEsc([string]$s) { return [System.Net.WebUtility]::HtmlEncode($s) }
$jsonPath = Join-Path $OutDir 'report.json'
$htmlPath = Join-Path $OutDir 'report.html'
[IO.File]::WriteAllText($jsonPath, ($report | ConvertTo-Json -Depth 8), $Utf8)

$sb = New-Object Text.StringBuilder
[void]$sb.Append(@'
<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><title>flash-sh 题目集报告</title>
<style>
body{font-family:"Segoe UI","Microsoft YaHei",sans-serif;margin:24px;color:#1d2330;background:#f6f8fb}
h1{font-size:22px}h2{font-size:17px;margin-top:28px;border-bottom:1px solid #d6dde8;padding-bottom:4px}
table{border-collapse:collapse;background:#fff;margin:8px 0}td,th{border:1px solid #d6dde8;padding:4px 10px;text-align:left;font-size:13px}
th{background:#eef2f8}.ok{color:#137333}.bad{color:#b3261e}.num{text-align:right;font-variant-numeric:tabular-nums}
.big{font-size:28px;font-weight:600}details{background:#fff;border:1px solid #d6dde8;margin:6px 0;padding:6px 10px}
summary{cursor:pointer;font-family:Consolas,monospace}pre{background:#0f1420;color:#e4e8f0;padding:10px;overflow:auto;font-size:12px}
.bar{height:8px;background:#e3e8f0;border-radius:4px;min-width:120px}.bar>i{display:block;height:8px;background:#2e7d32;border-radius:4px}
</style></head><body>
'@)
[void]$sb.Append('<h1>flash-sh 题目集报告</h1>')
[void]$sb.Append('<h2>环境</h2><table>')
foreach ($k in @('windows', 'cpu', 'powershell', 'time', 'machine')) { [void]$sb.Append("<tr><th>$k</th><td>$(HtmlEsc ([string]$envInfo[$k]))</td></tr>") }
foreach ($k in $envInfo.shells.Keys) { [void]$sb.Append("<tr><th>$(HtmlEsc $k)</th><td>$(HtmlEsc $envInfo.shells[$k].version)<br><small>$(HtmlEsc $envInfo.shells[$k].path)</small></td></tr>") }
[void]$sb.Append('</table>')
if ($cases.Count -gt 0) {
  $sm = $report.summary
  [void]$sb.Append("<h2>总通过率</h2><p class='big'>$($sm.passed) / $($sm.total)（$($sm.passRate)%）</p>")
  [void]$sb.Append("<p>对照方式：$(if ($Mode -eq 'out') { '与 .out（Linux bash 5.2 生成）比' } else { '与参照 shell ' + (HtmlEsc $Ref) + ' 比' })；已知参照差异 $($sm.knownDiff)，失败 $($sm.failed)。</p>")
  if ($report.refScore) { [void]$sb.Append("<p>参照 shell <b>$(HtmlEsc $report.refScore.shell)</b> 与 .out 一致：$($report.refScore.passed) / $($report.refScore.total)</p>") }
  [void]$sb.Append('<h2>分类通过率</h2><table><tr><th>类别</th><th>flash-sh</th><th></th>')
  if ($report.refScore) { [void]$sb.Append("<th>$(HtmlEsc $report.refScore.shell)</th>") }
  [void]$sb.Append('<th>失败题</th></tr>')
  foreach ($k in $cats.Keys) {
    $v = $cats[$k]; $pc = [int](100 * $v.passed / [Math]::Max(1, $v.total))
    [void]$sb.Append("<tr><td>$(HtmlEsc $k)</td><td class='num'>$($v.passed)/$($v.total)</td><td><div class='bar'><i style='width:$pc%'></i></div></td>")
    if ($report.refScore) { $rc = $report.refScore.categories[$k]; [void]$sb.Append("<td class='num'>$($rc.passed)/$($rc.total)</td>") }
    [void]$sb.Append("<td>$(HtmlEsc (($v.failed | ForEach-Object { $_.Split('/')[1] }) -join ', '))</td></tr>")
  }
  [void]$sb.Append('</table>')
  [void]$sb.Append("<h2>失败题（$($failures.Count)）</h2>")
  foreach ($f in $failures) {
    [void]$sb.Append("<details><summary class='bad'>$(HtmlEsc $f.id)（退出码 预期 $(HtmlEsc $f.exit) / 实际 $(HtmlEsc $f.got)）</summary><pre>$(HtmlEsc $f.diff)</pre>")
    if ($f.stderr) { [void]$sb.Append("<p>stderr：</p><pre>$(HtmlEsc $f.stderr)</pre>") }
    if ($f.refdiff.Count -gt 0) { [void]$sb.Append("<p>@refdiff：$(HtmlEsc ($f.refdiff -join '；'))</p>") }
    [void]$sb.Append('</details>')
  }
}
if ($report.bench) {
  [void]$sb.Append("<h2>性能对比（中位数，毫秒，每项 $BenchN 次）</h2><table><tr><th>场景</th>")
  foreach ($s in $shells) { [void]$sb.Append("<th>$(HtmlEsc $s.Label)</th>") }
  if ($gb) { [void]$sb.Append('<th>flash-sh / gitbash</th>') }
  [void]$sb.Append('</tr>')
  foreach ($row in $report.bench.rows) {
    [void]$sb.Append("<tr><td>$(HtmlEsc $row.name)<br><small>$(HtmlEsc $row.desc)</small></td>")
    foreach ($s in $shells) { [void]$sb.Append("<td class='num'>$($row.ms[$s.Label])</td>") }
    if ($gb -and $row.ms['gitbash'] -and $row.ms['flash-sh']) {
      $ratio = [Math]::Round($row.ms['flash-sh'] / $row.ms['gitbash'], 2)
      [void]$sb.Append("<td class='num $(if ($ratio -le 1) { 'ok' } else { 'bad' })'>$ratio×</td>")
    } elseif ($gb) { [void]$sb.Append('<td></td>') }
    [void]$sb.Append('</tr>')
  }
  [void]$sb.Append('</table>')
}
[void]$sb.Append('</body></html>')
[IO.File]::WriteAllText($htmlPath, $sb.ToString(), $Utf8)
try { Remove-Item -LiteralPath $script:TempRoot -Recurse -Force -ErrorAction SilentlyContinue } catch { }
Say ''
Say "报告：$htmlPath" Green
Say "      $jsonPath"
if (-not $NoOpen -and -not $env:CI -and -not $env:GITHUB_ACTIONS) { try { Start-Process $htmlPath } catch { } }
if ($cases.Count -gt 0 -and $report.summary.failed -gt 0) { exit 1 }
exit 0
