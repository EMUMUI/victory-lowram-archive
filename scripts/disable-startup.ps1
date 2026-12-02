# 关闭指定的开机自启服务（需要管理员权限运行）
#
#   pwsh -NoProfile -File scripts\disable-startup.ps1 -WhatIfOnly     # 只看会改什么
#   pwsh -NoProfile -File scripts\disable-startup.ps1                 # 真正执行
#   pwsh -NoProfile -File scripts\disable-startup.ps1 -Rollback       # 全部恢复
#
# 只改 StartType，不删除服务：`Set-Service -StartupType Disabled` 之后
# 随时可以用 -Rollback 改回 Automatic。
#
# 注意：XboxService（微软 GameInput，签名有效）不在列表里，保留。

param(
    [switch]$WhatIfOnly,
    [switch]$Rollback
)

$ErrorActionPreference = 'Continue'

# 要关的服务，以及关掉之后会失去什么（写在这里免得以后忘）
$targets = @(
    @{ Name = 'GameViewerService';                 Lose = '网易 GameViewer 远程串流控制（不用远程玩就没事）' }
    @{ Name = 'CoworkVMService';                   Lose = 'Claude 桌面版的协作虚拟机功能' }
    @{ Name = 'CodexSandboxService.OpenAI.Codex';  Lose = 'OpenAI Codex 的沙箱服务（不用 Codex 就没事）' }
    @{ Name = 'GamingServices';                    Lose = '微软商店/XGP 游戏的安装与运行' }
    @{ Name = 'GamingServicesNet';                 Lose = '同上，XGP 联网校验' }
    @{ Name = 'GameInputRedistService';            Lose = '微软 GameInput 手柄支持——玩手柄的话可能失灵' }
)

$stateFile = Join-Path $PSScriptRoot 'disabled-startup.json'

if ($Rollback) {
    if (-not (Test-Path $stateFile)) { Write-Host '没有找到记录文件，无法回滚' -ForegroundColor Red; exit 1 }
    $saved = Get-Content $stateFile -Raw | ConvertFrom-Json
    foreach ($s in $saved) {
        Write-Host ("恢复 {0} -> {1}" -f $s.Name, $s.StartType)
        Set-Service -Name $s.Name -StartupType $s.StartType -ErrorAction Continue
    }
    Remove-Item $stateFile -Force
    Write-Host '回滚完成' -ForegroundColor Green
    exit 0
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin -and -not $WhatIfOnly) {
    Write-Host '需要管理员权限：右键 PowerShell -> 以管理员身份运行，再执行本脚本' -ForegroundColor Red
    exit 1
}

$before = @()
foreach ($t in $targets) {
    $svc = Get-Service -Name $t.Name -ErrorAction SilentlyContinue
    if (-not $svc) { Write-Host ("跳过 {0}：没有这个服务" -f $t.Name) -ForegroundColor DarkGray; continue }
    $before += [pscustomobject]@{ Name = $svc.Name; StartType = $svc.StartType.ToString() }
    if ($WhatIfOnly) {
        Write-Host ("会改 {0,-32} {1,-10} 关掉会失去: {2}" -f $svc.Name, $svc.StartType, $t.Lose)
        continue
    }
    Write-Host ("关闭 {0,-32} (原 {1})  关掉会失去: {2}" -f $svc.Name, $svc.StartType, $t.Lose)
    if ($svc.Status -eq 'Running') { Stop-Service -Name $t.Name -Force -ErrorAction Continue }
    Set-Service -Name $t.Name -StartupType Disabled -ErrorAction Continue
}

if ($WhatIfOnly) { Write-Host "`n(只看，没有改动)" -ForegroundColor Yellow; exit 0 }

$before | ConvertTo-Json | Set-Content $stateFile -Encoding UTF8
Write-Host "`n记录已写入 $stateFile；要恢复请运行本脚本 -Rollback" -ForegroundColor Green
Write-Host '下次开机生效；本会话内已停止的服务立即停止。' -ForegroundColor DarkGray