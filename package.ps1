<#
.SYNOPSIS
    Готовый к раздаче архив Rust-IDE Python для Windows (для GitHub Releases).

.DESCRIPTION
    Собирает release через build.ps1 (если не передан -SkipBuild) и
    складывает в dist\Rust-IDE-Python-<версия>-windows-x64\ всё, что нужно
    для запуска без Rust и без исходников:

        rust-ide.exe          программа (C-рантайм вшит, VC++ Redistributable не нужен)
        conpty.dll,
        OpenConsole.exe       терминал (ConPTY от Microsoft, лицензия MIT)
        modules\*.dll         модули (базы данных)
        languages\<id>\       подсветка языков (tree-sitter)
        LICENSE, README.md, ПРОЧТИ.txt

    Рядом кладёт .zip этой папки и печатает его SHA-256.
    Python, Pyright, ipykernel и debugpy в архив не входят: их ставит
    пользователь, IDE подсказывает как.

.EXAMPLE
    .\package.ps1              # Собрать и упаковать
    .\package.ps1 -SkipBuild   # Упаковать то, что уже собрано
#>

[CmdletBinding()]
param(
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ProjectRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$ReleaseDir  = Join-Path $ProjectRoot 'target\release'

function Write-Step([string]$text) {
    Write-Host ""
    Write-Host "==> $text" -ForegroundColor Cyan
}

# Версия из [package] в Cargo.toml.
$cargo = Get-Content -LiteralPath (Join-Path $ProjectRoot 'Cargo.toml') -Encoding UTF8
$version = $null
$inPackage = $false
foreach ($line in $cargo) {
    if ($line -match '^\s*\[(.+)\]\s*$') { $inPackage = ($Matches[1] -eq 'package'); continue }
    if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1]; break }
}
if (-not $version) { throw 'Не нашёл version в [package] файла Cargo.toml.' }

if (-not $SkipBuild) {
    Write-Step "Сборка release (build.ps1)..."
    & (Join-Path $ProjectRoot 'build.ps1') -ForceAll -SkipServer
    if (-not $?) { throw 'build.ps1 завершился с ошибкой.' }
}

Write-Step "Проверка собранного..."
$exe = Join-Path $ReleaseDir 'rust-ide.exe'
$required = @(
    $exe,
    (Join-Path $ReleaseDir 'conpty.dll'),
    (Join-Path $ReleaseDir 'OpenConsole.exe')
)
foreach ($file in $required) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Нет файла $file. Запустите сборку (deploy.bat) или package.ps1 без -SkipBuild."
    }
}
$modulesDir = Join-Path $ProjectRoot 'modules'
$languagesDir = Join-Path $ProjectRoot 'languages'
$modules = @(Get-ChildItem -LiteralPath $modulesDir -Filter '*.dll' -File -ErrorAction SilentlyContinue)
if ($modules.Count -eq 0) { throw "В $modulesDir нет модулей (*.dll)." }
$packs = @(Get-ChildItem -LiteralPath $languagesDir -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'package.json') })
if ($packs.Count -eq 0) { throw "В $languagesDir нет языковых пакетов." }

$name = "Rust-IDE-Python-$version-windows-x64"
$distRoot = Join-Path $ProjectRoot 'dist'
$out = Join-Path $distRoot $name
$zip = Join-Path $distRoot "$name.zip"

Write-Step "Сборка папки $name..."
if (Test-Path -LiteralPath $out) { Remove-Item -LiteralPath $out -Recurse -Force }
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
New-Item -ItemType Directory -Path $out | Out-Null

foreach ($file in $required) { Copy-Item -LiteralPath $file -Destination $out }

$outModules = Join-Path $out 'modules'
New-Item -ItemType Directory -Path $outModules | Out-Null
foreach ($module in $modules) { Copy-Item -LiteralPath $module.FullName -Destination $outModules }

$outLanguages = Join-Path $out 'languages'
New-Item -ItemType Directory -Path $outLanguages | Out-Null
foreach ($pack in $packs) {
    $target = Join-Path $outLanguages $pack.Name
    New-Item -ItemType Directory -Path $target | Out-Null
    # Только то, что читает IDE: грамматика и запросы подсветки.
    Get-ChildItem -LiteralPath $pack.FullName -File |
        Where-Object { $_.Extension -in @('.dll', '.json', '.scm') } |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $target }
}

foreach ($doc in @('LICENSE', 'README.md')) {
    $path = Join-Path $ProjectRoot $doc
    if (Test-Path -LiteralPath $path) { Copy-Item -LiteralPath $path -Destination $out }
}

$readme = @"
Rust-IDE Python $version — нативная IDE для Python (PyCharm + Spyder, Jupyter, отладчик).

ЗАПУСК
  Распакуйте архив в любую папку (например C:\Programs\Rust-IDE-Python)
  и запустите rust-ide.exe. Установка не нужна. Папки modules и languages
  должны лежать рядом с rust-ide.exe.

ЧТО НУЖНО ДЛЯ PYTHON
  * Python с python.org (Microsoft Store Python не подходит для .venv).
  * Pyright — автодополнение и проверка кода:  npm install -g pyright
    (нужен Node.js с nodejs.org) или  pip install pyright  в окружении проекта.
  * Для консоли Python, ноутбуков и отладки IDE сама предложит поставить
    в окружение проекта ipykernel и debugpy.
  * Форматирование кода (Ctrl+Alt+L):  pip install ruff

НАСТРОЙКИ
  Общие — в %APPDATA%\Rust-IDE-Python, настройки проекта — в папке
  .rust-ide внутри проекта (как .idea у PyCharm).

Исходники, описание и сообщения об ошибках: README.md и страница проекта
на GitHub. Лицензия MIT (файл LICENSE).
"@
# С BOM, чтобы Блокнот на любой Windows показал кириллицу.
$utf8Bom = New-Object System.Text.UTF8Encoding($true)
[System.IO.File]::WriteAllText((Join-Path $out 'ПРОЧТИ.txt'), ($readme -replace "`r?`n", "`r`n"), $utf8Bom)

Write-Step "Архив $name.zip..."
Compress-Archive -Path $out -DestinationPath $zip -CompressionLevel Optimal
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
$size = [math]::Round((Get-Item -LiteralPath $zip).Length / 1MB, 1)

Write-Host ""
Write-Host "Готово: $zip ($size МБ)" -ForegroundColor Green
Write-Host "SHA-256: $hash"
Write-Host ""
Write-Host "Выложить: GitHub -> Releases -> Draft a new release -> тег v$version -> прикрепить zip."
