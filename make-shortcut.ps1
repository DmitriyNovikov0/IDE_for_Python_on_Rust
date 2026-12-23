<#
.SYNOPSIS
    Ярлык «Rust-IDE Python» на рабочем столе и в меню «Пуск».

.DESCRIPTION
    Ведёт на target\release\rust-ide.exe этого проекта, с иконкой
    assets\icon.ico, так что его не спутать с PHP-версией IDE.
    Существующий ярлык обновляется. build.ps1 вызывает этот скрипт после
    сборки; можно запустить и самому.

.EXAMPLE
    .\make-shortcut.ps1              # Рабочий стол и меню «Пуск»
    .\make-shortcut.ps1 -DesktopOnly # Только рабочий стол
#>

[CmdletBinding()]
param(
    [switch]$DesktopOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ProjectRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$Exe  = Join-Path $ProjectRoot 'target\release\rust-ide.exe'
$Icon = Join-Path $ProjectRoot 'assets\icon.ico'
$Name = 'Rust-IDE Python.lnk'

if (-not (Test-Path -LiteralPath $Exe)) {
    Write-Host "Нет $Exe — сначала соберите IDE (deploy.bat). Ярлык не создан." -ForegroundColor Yellow
    exit 0
}

$folders = @([Environment]::GetFolderPath('Desktop'))
if (-not $DesktopOnly) {
    $folders += Join-Path ([Environment]::GetFolderPath('Programs')) 'Rust-IDE'
}

$shell = New-Object -ComObject WScript.Shell
foreach ($folder in $folders) {
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
    $path = Join-Path $folder $Name
    $link = $shell.CreateShortcut($path)
    $link.TargetPath       = $Exe
    $link.WorkingDirectory = $ProjectRoot
    $link.IconLocation     = "$Icon,0"
    $link.Description      = 'Rust-IDE для Python'
    $link.Save()
    Write-Host "  Ярлык: $path" -ForegroundColor Gray
}
