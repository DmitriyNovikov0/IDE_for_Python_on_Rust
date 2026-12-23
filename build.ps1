<#
.SYNOPSIS
    Локальная инкрементальная сборка Rust IDE (без выкладки куда-либо).

.DESCRIPTION
    Считает SHA-256 исходников в `.build-state.json`.
    Каталоги `target` и `.git` в хеш не входят.
    Если исходники изменились (или передан -ForceAll), запускает
    `cargo build --release` в каталоге проекта. Модули в `modules` кладёт
    сам `build.rs`; скрипт только проверяет, что они на месте.

    Языковой сервер Python (Pyright) не собирается: скрипт только
    проверяет, что он установлен, и подсказывает, как его поставить.
    Без него IDE работает без автодополнения и проверки кода.

    Языковые пакеты (Python, JavaScript, JSON, ...) собираются из
    `language-pack\packs\<id>` в `languages\<id>`: грамматика `grammar.dll`,
    `package.json` и `highlights.scm`. Грамматика пересобирается, только
    если изменился `language-pack\Cargo.toml` или `src\lib.rs`.

.EXAMPLE
    .\build.ps1                # Собрать release, только если исходники изменились
    .\build.ps1 -DryRun        # Показать изменения, ничего не собирать
    .\build.ps1 -Init          # Запомнить текущие исходники и выйти
    .\build.ps1 -ForceAll      # Пересобрать release, даже если хеши совпали
    .\build.ps1 -SkipServer    # Не проверять языковой сервер
    .\build.ps1 -SkipLanguages # Не трогать языковые пакеты

    После сборки make-shortcut.ps1 обновляет ярлык «Rust-IDE Python» на
    рабочем столе и в меню «Пуск».
#>

[CmdletBinding()]
param(
    [switch]$Init,
    [switch]$DryRun,
    [switch]$ForceAll,
    [switch]$SkipServer,
    [switch]$SkipLanguages
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# ==============================================================================
# ПУТИ И ИСКЛЮЧЕНИЯ
# ==============================================================================
$ProjectRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$StateFile   = Join-Path $ProjectRoot '.build-state.json'
$PluginsDir  = Join-Path $ProjectRoot 'plugins'
$ServersDir  = Join-Path $ProjectRoot 'servers'
$PackSrcDir  = Join-Path $ProjectRoot 'language-pack'
$LanguagesDir = Join-Path $ProjectRoot 'languages'
$ModulesDir  = Join-Path $ProjectRoot 'modules'

# Имена каталогов, которые не обходим (на любом уровне вложенности).
$ExcludedDirNames = @('target', '.git', 'servers', 'languages', 'modules', 'tools', 'dist', '_sync', '_to_delete')

# Префиксы каталогов верхнего уровня, которые не обходим (резервные копии).
$ExcludedDirPrefixes = @('_backup')

# Файл состояния — не исходник.
$ExcludedRelFiles = @(
    '.build-state.json'
)

# Модули грузятся только при использовании функции (БД); кладёт их build.rs.
$ModuleDlls = @('db.dll')

# ==============================================================================
# ВСПОМОГАТЕЛЬНЫЕ ФУНКЦИИ
# ==============================================================================
function Write-Step([string]$Message) {
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Should-ExcludeDir([string]$RelUnixPath) {
    if ([string]::IsNullOrEmpty($RelUnixPath)) {
        return $false
    }
    foreach ($prefix in $ExcludedDirPrefixes) {
        if ($RelUnixPath.StartsWith($prefix)) {
            return $true
        }
    }
    foreach ($part in ($RelUnixPath -split '/')) {
        foreach ($name in $ExcludedDirNames) {
            if ($part -eq $name) {
                return $true
            }
        }
    }
    return $false
}

function Should-ExcludeFile([string]$RelUnixPath) {
    # Старые копии плагинов, отодвинутые build.rs, пока IDE была запущена.
    if ($RelUnixPath -like 'plugins/*.locked-*') {
        return $true
    }
    foreach ($name in $ExcludedRelFiles) {
        if ($RelUnixPath -eq $name) {
            return $true
        }
    }
    return $false
}

function Scan-ProjectFiles {
    $result = @{}
    $sha256 = [System.Security.Cryptography.SHA256]::Create()

    try {
        if (-not (Test-Path -LiteralPath $ProjectRoot)) {
            throw "Каталог проекта не найден: $ProjectRoot"
        }

        $baseFull = (Resolve-Path -LiteralPath $ProjectRoot).Path.TrimEnd('\', '/')
        $queue = New-Object System.Collections.Generic.Queue[string]
        $queue.Enqueue($baseFull)

        while ($queue.Count -gt 0) {
            $currentDir = $queue.Dequeue()

            try {
                $dirInfo = New-Object System.IO.DirectoryInfo($currentDir)
                if (($dirInfo.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
                    continue
                }

                foreach ($subDir in $dirInfo.GetDirectories()) {
                    if (($subDir.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
                        continue
                    }
                    $relDir = $subDir.FullName.Substring($baseFull.Length).TrimStart('\', '/') -replace '\\', '/'
                    if (Should-ExcludeDir $relDir) {
                        continue
                    }
                    $queue.Enqueue($subDir.FullName)
                }

                foreach ($file in $dirInfo.GetFiles()) {
                    if (($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
                        continue
                    }
                    $relFile = $file.FullName.Substring($baseFull.Length).TrimStart('\', '/') -replace '\\', '/'
                    if (Should-ExcludeFile $relFile) {
                        continue
                    }

                    $stream = [System.IO.File]::OpenRead($file.FullName)
                    try {
                        $hashBytes = $sha256.ComputeHash($stream)
                    } finally {
                        $stream.Dispose()
                    }
                    $hash = [System.BitConverter]::ToString($hashBytes).Replace('-', '').ToLowerInvariant()
                    $result[$relFile] = @{
                        Hash     = $hash
                        FullPath = $file.FullName
                        Size     = $file.Length
                    }
                }
            } catch {
                Write-Warning "Пропущен недоступный путь: $currentDir ($($_.Exception.Message))"
            }
        }
    } finally {
        $sha256.Dispose()
    }

    return $result
}

function Load-State {
    if (-not (Test-Path -LiteralPath $StateFile)) {
        return @{}
    }
    $raw = Get-Content -LiteralPath $StateFile -Raw -Encoding UTF8
    if ([string]::IsNullOrWhiteSpace($raw)) {
        return @{}
    }
    $parsed = $raw | ConvertFrom-Json
    $map = @{}
    if ($parsed -and $parsed.files) {
        foreach ($prop in $parsed.files.PSObject.Properties) {
            $map[$prop.Name] = [string]$prop.Value
        }
    }
    return $map
}

function Save-State([hashtable]$CurrentFiles) {
    $filesOrdered = [ordered]@{}
    foreach ($key in ($CurrentFiles.Keys | Sort-Object)) {
        $filesOrdered[$key] = $CurrentFiles[$key].Hash
    }
    $payload = [ordered]@{
        updated_at = (Get-Date).ToString('yyyy-MM-ddTHH:mm:ssK')
        file_count = $filesOrdered.Count
        files      = $filesOrdered
    }
    $json = $payload | ConvertTo-Json -Depth 4
    [System.IO.File]::WriteAllText($StateFile, $json, (New-Object System.Text.UTF8Encoding($false)))
}

function Assert-PluginDlls {
    # build.rs копирует модули в modules при release-сборке. Здесь только проверка.
    foreach ($name in $ModuleDlls) {
        $path = Join-Path $ModulesDir $name
        if (-not (Test-Path -LiteralPath $path)) {
            throw "После сборки нет $path. Проверьте вывод cargo выше."
        }
        Write-Host "  $name -> $path" -ForegroundColor Gray
    }
}

function Ensure-LanguageServer {
    # Pyright ставится отдельно (npm или pip), здесь только проверка.
    # Нет сервера — предупреждение, а не ошибка: IDE работает и без него.
    if (Get-Command pyright-langserver -ErrorAction SilentlyContinue) {
        Write-Host "Языковой сервер Python (Pyright) найден." -ForegroundColor Gray
        return
    }
    Write-Host "Pyright не найден: в IDE не будет автодополнения и проверки Python-кода." -ForegroundColor Yellow
    Write-Host "  Установка: npm install -g pyright   (или pip install pyright в venv проекта)" -ForegroundColor Yellow
}

function Ensure-ConPty {
    # Свежий ConPTY от Microsoft (conpty.dll и OpenConsole.exe) рядом с
    # rust-ide.exe: portable-pty берёт его вместо встроенного в Windows 10,
    # у которого курсор в терминале съезжает на русском тексте. Один раз
    # скачивается с NuGet; без сети — предупреждение, терминал работает
    # на встроенном.
    $releaseDir = Join-Path $ProjectRoot 'target\release'
    $dll    = Join-Path $releaseDir 'conpty.dll'
    $host_  = Join-Path $releaseDir 'OpenConsole.exe'
    $marker = Join-Path $releaseDir 'conpty.version'
    if ((Test-Path -LiteralPath $dll) -and (Test-Path -LiteralPath $host_) -and (Test-Path -LiteralPath $marker)) {
        Write-Host "ConPTY для терминала уже на месте ($((Get-Content -LiteralPath $marker -Raw).Trim()))." -ForegroundColor Gray
        return
    }
    Write-Step "ConPTY для терминала (Microsoft.Windows.Console.ConPTY с NuGet)..."
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $feed = 'https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty'
        $versions = (Invoke-RestMethod -Uri "$feed/index.json" -UseBasicParsing).versions |
            Where-Object { $_ -notmatch '-' }
        $version = $versions | Select-Object -Last 1
        if (-not $version) { throw 'на NuGet нет стабильной версии' }
        $work = Join-Path $ProjectRoot 'target\conpty'
        if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
        New-Item -ItemType Directory -Force -Path $work | Out-Null
        $zip = Join-Path $work 'conpty.zip'
        Invoke-WebRequest -Uri "$feed/$version/microsoft.windows.console.conpty.$version.nupkg" -OutFile $zip -UseBasicParsing
        Expand-Archive -LiteralPath $zip -DestinationPath (Join-Path $work 'pkg') -Force
        $pkg = Join-Path $work 'pkg'
        $pick = {
            param([string]$Name)
            Get-ChildItem -LiteralPath $pkg -Recurse -File -Filter $Name |
                Where-Object { $_.FullName -match '(\\|-)x64(\\|$)' } |
                Select-Object -First 1
        }
        $foundDll  = & $pick 'conpty.dll'
        $foundHost = & $pick 'OpenConsole.exe'
        if (-not $foundDll -or -not $foundHost) { throw 'в пакете нет x64 conpty.dll или OpenConsole.exe' }
        New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
        Copy-Item -LiteralPath $foundDll.FullName -Destination $dll -Force
        Copy-Item -LiteralPath $foundHost.FullName -Destination $host_ -Force
        Set-Content -LiteralPath $marker -Value $version -Encoding ASCII
        Write-Host "  conpty.dll и OpenConsole.exe $version -> $releaseDir" -ForegroundColor Gray
    } catch {
        Write-Host "ConPTY не скачан ($($_.Exception.Message)). Терминал будет на встроенном в Windows." -ForegroundColor Yellow
    }
}

function Get-TextHash([string[]]$Paths) {
    $sha256 = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = New-Object System.Collections.Generic.List[byte]
        foreach ($path in $Paths) {
            $bytes.AddRange([System.IO.File]::ReadAllBytes($path))
        }
        $hash = $sha256.ComputeHash($bytes.ToArray())
        return [System.BitConverter]::ToString($hash).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha256.Dispose()
    }
}

function Ensure-LanguagePackages {
    # Собирает languages\<id>\ из language-pack\packs\<id>\.
    # Неудача одного пакета — предупреждение: IDE откроет файл без подсветки.
    $packsDir = Join-Path $PackSrcDir 'packs'
    if (-not (Test-Path -LiteralPath $packsDir)) {
        return
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host "cargo не найден — языковые пакеты пропущены." -ForegroundColor Yellow
        return
    }
    $stamp = Get-TextHash @(
        (Join-Path $PackSrcDir 'Cargo.toml'),
        (Join-Path $PackSrcDir 'src\lib.rs')
    )
    $manifest = Join-Path $PackSrcDir 'Cargo.toml'
    $built = Join-Path $PackSrcDir 'target\release\language_pack.dll'
    foreach ($pack in (Get-ChildItem -LiteralPath $packsDir -Directory | Sort-Object Name)) {
        $id = $pack.Name
        $target = Join-Path $LanguagesDir $id
        $grammar = Join-Path $target 'grammar.dll'
        $marker = Join-Path $target '.grammar-stamp'
        New-Item -ItemType Directory -Force -Path $target | Out-Null
        # package.json и highlights.scm копируются всегда: это секунды.
        Copy-Item -Path (Join-Path $pack.FullName '*') -Destination $target -Force
        if ((Test-Path -LiteralPath $grammar) -and (Test-Path -LiteralPath $marker) -and
            ((Get-Content -LiteralPath $marker -Raw).Trim() -eq $stamp)) {
            Write-Host "  $id — грамматика актуальна" -ForegroundColor Gray
            continue
        }
        Write-Host "  $id — сборка грамматики..." -ForegroundColor Cyan
        & cargo build --release --manifest-path $manifest --features $id
        if ($LASTEXITCODE -ne 0) {
            Write-Host "  $id — сборка не удалась (код $LASTEXITCODE), пакет без подсветки." -ForegroundColor Yellow
            continue
        }
        Copy-Item -LiteralPath $built -Destination $grammar -Force
        Set-Content -LiteralPath $marker -Value $stamp -Encoding ASCII
        Write-Host "  $id -> $grammar" -ForegroundColor Gray
    }
}

# ==============================================================================
# ОСНОВНОЙ СЦЕНАРИЙ
# ==============================================================================
Write-Host "==========================================================" -ForegroundColor DarkCyan
Write-Host "  Rust IDE — локальная сборка release (без выкладки)" -ForegroundColor Green
Write-Host "==========================================================" -ForegroundColor DarkCyan

Write-Step "Сканирование исходников..."
$currentFiles = Scan-ProjectFiles
Write-Host "Проиндексировано файлов: $($currentFiles.Count)" -ForegroundColor Gray

if ($Init) {
    Save-State $currentFiles
    Write-Host ""
    Write-Host "Готово! Текущее состояние ($($currentFiles.Count) файлов) сохранено в .build-state.json." -ForegroundColor Green
    Write-Host "При следующем запуске build.ps1 release соберётся ТОЛЬКО если исходники изменятся." -ForegroundColor Green
    exit 0
}

# Сервер проверяется независимо от того, менялись ли исходники IDE.
if (-not $DryRun -and -not $SkipServer) {
    Ensure-LanguageServer
}
if (-not $DryRun) {
    Ensure-ConPty
}
if (-not $DryRun -and -not $SkipLanguages) {
    Write-Step "Языковые пакеты..."
    Ensure-LanguagePackages
}

$prevState = Load-State
if ($prevState.Count -eq 0 -and -not $ForceAll) {
    Write-Host ""
    Write-Host "Файл состояния .build-state.json ещё не создан." -ForegroundColor Yellow
    Write-Host "  - Если текущие исходники уже собраны:  .\build.ps1 -Init" -ForegroundColor Yellow
    Write-Host "  - Если нужно собрать release сейчас:   .\build.ps1 -ForceAll" -ForegroundColor Yellow
    exit 1
}

$added    = New-Object System.Collections.Generic.List[string]
$modified = New-Object System.Collections.Generic.List[string]
$deleted  = New-Object System.Collections.Generic.List[string]

foreach ($key in ($currentFiles.Keys | Sort-Object)) {
    if ($ForceAll) {
        $modified.Add($key)
    } elseif (-not $prevState.ContainsKey($key)) {
        $added.Add($key)
    } elseif ($prevState[$key] -ne $currentFiles[$key].Hash) {
        $modified.Add($key)
    }
}

if (-not $ForceAll) {
    foreach ($oldKey in ($prevState.Keys | Sort-Object)) {
        if (-not $currentFiles.ContainsKey($oldKey)) {
            $deleted.Add($oldKey)
        }
    }
}

if ($added.Count -eq 0 -and $modified.Count -eq 0 -and $deleted.Count -eq 0) {
    Write-Host ""
    Write-Host "Изменённых или новых файлов нет — сборка не требуется!" -ForegroundColor Green
    exit 0
}

Write-Host ""
Write-Host "Изменились исходники: $($added.Count + $modified.Count + $deleted.Count)" -ForegroundColor White
foreach ($f in $added)    { Write-Host "  [+] $f" -ForegroundColor Green }
foreach ($f in $modified) { Write-Host "  [~] $f" -ForegroundColor Yellow }
foreach ($d in $deleted)  { Write-Host "  [-] $d" -ForegroundColor DarkYellow }

Write-Host ""
Write-Host "План:" -ForegroundColor Cyan
Write-Host "  - cargo build --release в $ProjectRoot"
Write-Host "  - проверка модулей в $ModulesDir (их кладёт build.rs)"

if ($DryRun) {
    Write-Host ""
    Write-Host "[DryRun] Сборка пропущена." -ForegroundColor Magenta
    exit 0
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Утилита 'cargo' не найдена в PATH. Установите Rust и откройте новое окно консоли."
}

# Запущенный редактор держит target\release\rust-ide.exe, и cargo не может
# его заменить (os error 32). Windows разрешает переименовать запущенный exe:
# он уходит в rust-ide.old-*.exe и работает дальше, а новый кладётся рядом.
# Перезапустите редактор, чтобы получить новую версию.
$releaseExe = Join-Path $ProjectRoot 'target\release\rust-ide.exe'
Get-ChildItem -Path (Join-Path $ProjectRoot 'target\release') -Filter 'rust-ide.old-*.exe' -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
if (Test-Path -LiteralPath $releaseExe) {
    $running = Get-Process -Name 'rust-ide' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and ([IO.Path]::GetFullPath($_.Path) -ieq [IO.Path]::GetFullPath($releaseExe)) }
    if ($running) {
        $old = Join-Path (Split-Path $releaseExe) ("rust-ide.old-{0}.exe" -f (Get-Date -Format 'yyyyMMddHHmmss'))
        try {
            Move-Item -LiteralPath $releaseExe -Destination $old -Force -ErrorAction Stop
            Write-Host "  Редактор запущен: его exe отложен в $(Split-Path $old -Leaf). После сборки перезапустите редактор." -ForegroundColor Yellow
        } catch {
            throw "Редактор запущен из $releaseExe и файл не удалось отложить: закройте редактор и запустите сборку снова. ($_)"
        }
    }
}

Write-Step "Сборка release (cargo build --release)..."
Push-Location $ProjectRoot
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release завершился с кодом $LASTEXITCODE."
    }
} finally {
    Pop-Location
}

Write-Step "Проверка модулей в modules..."
Assert-PluginDlls

Write-Step "Ярлык Rust-IDE Python..."
& (Join-Path $ProjectRoot 'make-shortcut.ps1')

Save-State $currentFiles
Write-Host ""
Write-Host "ГОТОВО! Release собран, файл состояния .build-state.json актуализирован." -ForegroundColor Green
