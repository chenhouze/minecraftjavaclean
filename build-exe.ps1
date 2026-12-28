[CmdletBinding()]
param(
    [switch]$SkipTests,
    [string]$OutputPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSCommandPath
$ManifestPath = Join-Path $ProjectRoot 'Cargo.toml'

if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    $OutputPath = Join-Path $ProjectRoot 'mc-cleaner.exe'
}

function Invoke-CargoStep {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string[]]$Arguments
    )

    Write-Host "==> $Name" -ForegroundColor Cyan
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Name 失败，Cargo 退出码：$LASTEXITCODE"
    }
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw '未找到 Cargo。请先安装 Rust：https://rustup.rs/'
}
if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
    throw "未找到项目清单：$ManifestPath"
}

Push-Location -LiteralPath $ProjectRoot
try {
    if (-not $SkipTests) {
        Invoke-CargoStep -Name '运行回归测试' -Arguments @('test', '--locked')
    }
    Invoke-CargoStep -Name '编译 Windows 发布版' -Arguments @('build', '--release', '--locked')

    $BuiltExe = Join-Path $ProjectRoot 'target\release\mc-cleaner.exe'
    if (-not (Test-Path -LiteralPath $BuiltExe -PathType Leaf)) {
        throw "构建完成但未找到 EXE：$BuiltExe"
    }

    # EXE 图标使用系统占位图标（默认应用程序图标），缺失时先补生成。
    $IconFile = Join-Path $ProjectRoot 'icons\placeholder.ico'
    if (-not (Test-Path -LiteralPath $IconFile -PathType Leaf)) {
        Write-Host '==> 生成系统占位图标' -ForegroundColor Cyan
        & pwsh -NoProfile -File (Join-Path $ProjectRoot 'make-placeholder-icon.ps1')
        if ($LASTEXITCODE -ne 0) {
            throw "生成系统占位图标失败，退出码：$LASTEXITCODE"
        }
    }

    $OutputDirectory = Split-Path -Parent $OutputPath
    if ($OutputDirectory -and -not (Test-Path -LiteralPath $OutputDirectory -PathType Container)) {
        New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
    }

    $TempOutput = "$OutputPath.tmp"
    Copy-Item -LiteralPath $BuiltExe -Destination $TempOutput -Force
    try {
        Move-Item -LiteralPath $TempOutput -Destination $OutputPath -Force
    }
    catch {
        # 正在运行的 EXE 可能被 Windows 锁定，此时保留旧版本并生成一个新文件。
        $FallbackPath = Join-Path $ProjectRoot 'mc-cleaner-new.exe'
        Move-Item -LiteralPath $TempOutput -Destination $FallbackPath -Force
        $OutputPath = $FallbackPath
        Write-Warning "原 EXE 正被占用，已改为生成：$OutputPath"
    }

    $File = Get-Item -LiteralPath $OutputPath
    $Hash = Get-FileHash -LiteralPath $OutputPath -Algorithm SHA256
    Write-Host ''
    Write-Host '构建完成，可双击启动：' -ForegroundColor Green
    Write-Host "路径：$($File.FullName)"
    Write-Host ('大小：{0:N2} MB' -f ($File.Length / 1MB))
    Write-Host "SHA-256：$($Hash.Hash)"
}
finally {
    Pop-Location
}
