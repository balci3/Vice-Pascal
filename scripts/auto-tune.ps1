param(
    [Parameter(Mandatory = $true)]
    [string]$OutFile,
    [Parameter(Mandatory = $true)]
    [string]$LarpRoot,
    [Parameter(Mandatory = $true)]
    [string]$RuntimeDir,
    [Parameter(Mandatory = $true)]
    [string]$GameDirFile
)

$ErrorActionPreference = 'SilentlyContinue'

# 1. Pick the NEWEST larp.exe so freshly built target\release\larp.exe always wins over an old bin\larp.exe
$exeCandidates = @(
    (Join-Path $LarpRoot 'target\release\larp.exe'),
    (Join-Path $LarpRoot 'bin\larp.exe'),
    (Join-Path $LarpRoot 'larp.exe')
) | Where-Object { Test-Path -LiteralPath $_ }

$bestExe = ''
if ($exeCandidates.Count -gt 0) {
    $bestExe = ($exeCandidates | ForEach-Object { Get-Item -LiteralPath $_ } | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1).FullName
}

# 2. Auto-locate game_scarlett_master.exe if game-dir.txt is missing or invalid
$gameDir = ''
if (Test-Path -LiteralPath $GameDirFile) {
    $saved = (Get-Content -LiteralPath $GameDirFile -TotalCount 1).Trim().Trim('"').TrimEnd('\')
    if ($saved -and (Test-Path -LiteralPath (Join-Path $saved 'game_scarlett_master.exe'))) {
        $gameDir = $saved
    }
}

if (-not $gameDir) {
    $drives = Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Free -ne $null } | Select-Object -ExpandProperty Root
    $foundExe = $null
    foreach ($drv in $drives) {
        if ($foundExe) { break }
        # Check root and depth 1..2 folders matching common game paths quickly
        $topDirs = @($drv)
        $topDirs += (Get-ChildItem -LiteralPath $drv -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName)
        foreach ($d in $topDirs) {
            $cand = Join-Path $d 'game_scarlett_master.exe'
            if (Test-Path -LiteralPath $cand) { $foundExe = $cand; break }
            if ($d -match 'Game|Xbox|GTA|Vice|Rockstar|Oyun|Steam|Epic|Program') {
                $sub = Get-ChildItem -LiteralPath $d -Directory -ErrorAction SilentlyContinue
                foreach ($s in $sub) {
                    $cand2 = Join-Path $s.FullName 'game_scarlett_master.exe'
                    if (Test-Path -LiteralPath $cand2) { $foundExe = $cand2; break }
                }
            }
            if ($foundExe) { break }
        }
    }
    if ($foundExe) {
        $gameDir = (Split-Path -Parent $foundExe).TrimEnd('\')
        [IO.File]::WriteAllText($GameDirFile, $gameDir + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
    }
}

# 3. Detect discrete GPU & true 64-bit VRAM from registry
$regGpus = @()
$classKey = 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
Get-ChildItem -Path $classKey | ForEach-Object {
    $props = Get-ItemProperty -Path $_.PSPath
    $name = $props.DriverDesc
    if (-not $name) { return }
    $mem = 0L
    if ($props.'HardwareInformation.qwMemorySize' -is [int64] -or $props.'HardwareInformation.qwMemorySize' -is [uint64]) {
        $mem = [int64]$props.'HardwareInformation.qwMemorySize'
    } elseif ($props.'HardwareInformation.MemorySize' -is [byte[]] -and $props.'HardwareInformation.MemorySize'.Length -ge 4) {
        $mem = [BitConverter]::ToUInt32($props.'HardwareInformation.MemorySize', 0)
    } elseif ($props.'HardwareInformation.MemorySize' -is [int32] -or $props.'HardwareInformation.MemorySize' -is [int64]) {
        $mem = [int64]$props.'HardwareInformation.MemorySize'
    }
    if ($mem -gt 0) {
        $regGpus += [PSCustomObject]@{ Name = $name.Trim(); VramBytes = $mem }
    }
}

if ($regGpus.Count -eq 0) {
    Get-CimInstance Win32_VideoController | ForEach-Object {
        if ($_.Name) {
            $regGpus += [PSCustomObject]@{ Name = $_.Name.Trim(); VramBytes = [int64]$_.AdapterRAM }
        }
    }
}

$bestGpu = $regGpus |
    Where-Object { $_.Name -notmatch 'Microsoft Basic|Parsec|Virtual|Remote' } |
    Sort-Object -Property @{
        Expression = {
            $n = $_.Name
            $discrete = ($n -match 'NVIDIA|GeForce|RTX|GTX|Radeon RX|Intel.*Arc')
            $isIntegrated = ($n -match 'UHD Graphics|HD Graphics|Iris|Vega|Radeon\(TM\) Graphics')
            if ($discrete -and -not $isIntegrated) { 2 } elseif (-not $isIntegrated) { 1 } else { 0 }
        }; Descending = $true
    }, @{ Expression = { $_.VramBytes }; Descending = $true } |
    Select-Object -First 1

$gpuName = if ($bestGpu) { $bestGpu.Name } else { 'Bilinmeyen GPU' }
$vramGb = if ($bestGpu -and $bestGpu.VramBytes -gt 0) {
    [Math]::Round($bestGpu.VramBytes / 1GB, 1)
} else {
    8.0
}

$hasNativeMesh = ($gpuName -match 'RTX\s*(20|30|40|50|60|A\d|PRO)|Radeon\s*RX\s*(6|7|8|9)\d{3}|Intel.*Arc')

# 4. System RAM & CPU threads
$cs = Get-CimInstance Win32_ComputerSystem
$ramGb = if ($cs -and $cs.TotalPhysicalMemory -gt 0) {
    [Math]::Round($cs.TotalPhysicalMemory / 1GB, 0)
} else {
    16
}
$threads = [Environment]::ProcessorCount
if ($threads -lt 2) { $threads = 4 }

# 5. Optimal automatic profile (zero user prompts)
$console = 'series-s'
$maxPsos = 3072
$idleFrames = 600
$ringMb = 160
$meshStable = 1
$tightReserve = 1
$shadowMesh = 'far'
$halfShadow = 0
$noShadows = 0
$texDrop = '0'
$texDistScale = 'auto'
$anisoMin = 8
$retryMs = 32
$uploadMb = if ($ramGb -ge 16) { 128 } elseif ($ramGb -ge 12) { 64 } else { 32 }
$preloadThreads = if ($ramGb -le 12) { 'low' } elseif ($ramGb -le 16) { 'medium' } else { 'high' }
$profileLabel = 'Otomatik Optimize'

if ($vramGb -le 6.5) {
    $console = 'series-s'
    $maxPsos = 1536
    $idleFrames = 300
    $ringMb = 48
    $shadowMesh = if ($hasNativeMesh) { 'far' } else { 'far' }
    $halfShadow = 0
    $texDrop = '1'
    $profileLabel = if ($hasNativeMesh) { '6 GB Otomatik (Donanim Mesh)' } else { '6 GB Otomatik (Stabil Pascal)' }
} elseif ($vramGb -le 9.5) {
    $console = 'series-s'
    $maxPsos = 3072
    $idleFrames = 600
    $ringMb = 80
    $shadowMesh = if ($hasNativeMesh) { 'off' } else { 'far' }
    $halfShadow = 0
    $texDrop = '0'
    $profileLabel = if ($hasNativeMesh) { '8 GB Otomatik (RTX)' } else { '8 GB Otomatik (GTX / Pascal)' }
} elseif ($vramGb -le 13.0) {
    $console = if ($hasNativeMesh) { 'series-x' } else { 'series-s' }
    $maxPsos = 3072
    $idleFrames = 600
    $ringMb = 160
    $shadowMesh = if ($hasNativeMesh) { 'off' } else { 'far' }
    $halfShadow = 0
    $texDrop = '0'
    $profileLabel = if ($hasNativeMesh) { '10-12 GB Otomatik (RTX Yuksek)' } else { '11 GB Otomatik (Pascal Stabil)' }
} else {
    $console = 'series-x'
    $maxPsos = 4096
    $idleFrames = 600
    $ringMb = 160
    $shadowMesh = 'off'
    $halfShadow = 0
    $texDrop = '0'
    $profileLabel = '16 GB+ Otomatik (Ultra)'
}

# 6. Non-destructively tune engine settings.ini ONLY where keys are still "default"
$dataDir = Join-Path $RuntimeDir 'data'
if (Test-Path -LiteralPath $dataDir) {
    Get-ChildItem -LiteralPath $dataDir -Directory -ErrorAction SilentlyContinue | ForEach-Object {
        $iniPath = Join-Path $_.FullName 'settings.ini'
        if (-not (Test-Path -LiteralPath $iniPath)) { return }
        $raw = Get-Content -LiteralPath $iniPath -Raw
        $updated = $raw
        # Always clean sharpening for better visual clarity (0.15 = crisp without speckle)
        $updated = [Regex]::Replace($updated, '(?m)^(\s*upscaler_sharpening\s*=\s*)default\b', '${1}0.15')
        if (-not $hasNativeMesh) {
            # Non-RT / software mesh emulation: disable heavy unseen RT & grass/particle shadow passes
            $updated = [Regex]::Replace($updated, '(?m)^(\s*rt_lod_light_shadows\s*=\s*)default\b', '${1}0')
            $updated = [Regex]::Replace($updated, '(?m)^(\s*rt_dynamic_shadows\s*=\s*)default\b', '${1}0')
            $updated = [Regex]::Replace($updated, '(?m)^(\s*shadow_grass_shadows\s*=\s*)default\b', '${1}0')
            $updated = [Regex]::Replace($updated, '(?m)^(\s*shadow_particle_shadows\s*=\s*)default\b', '${1}0')
        }
        if ($updated -ne $raw) {
            [IO.File]::WriteAllText($iniPath, $updated, [Text.UTF8Encoding]::new($false))
        }
    }
}

$safeGpu = ($gpuName -replace '[&|<>^%"!]', ' ').Trim()
$meshModeText = if ($hasNativeMesh) { 'Donanim Mesh' } else { 'Yazilim Mesh Emulasyon' }

$lines = @(
    "set `"LARP_EXE=$bestExe`""
    "set `"CFG_DETECTED_GPU=$safeGpu ($vramGb GB, $meshModeText)`""
    "set `"CFG_DETECTED_SYS=$ramGb GB RAM / $threads Thread`""
    "set `"CFG_PROFILE_NAME=$profileLabel`""
    "set `"CFG_CONSOLE=$console`""
    "set `"CFG_INPUT=auto`""
    "set `"CFG_MAX_PSOS=$maxPsos`""
    "set `"CFG_IDLE_FRAMES=$idleFrames`""
    "set `"CFG_RING_MB=$ringMb`""
    "set `"CFG_MESH_STABLE=$meshStable`""
    "set `"CFG_TIGHT_RESERVE=$tightReserve`""
    "set `"CFG_SHADOW_MESH=$shadowMesh`""
    "set `"CFG_HALF_SHADOW=$halfShadow`""
    "set `"CFG_NO_SHADOWS=$noShadows`""
    "set `"CFG_TEX_DROP=$texDrop`""
    "set `"CFG_TEX_DIST_SCALE=$texDistScale`""
    "set `"CFG_ANISO_MIN=$anisoMin`""
    "set `"CFG_RETRY_MS=$retryMs`""
    "set `"CFG_UPLOAD_MB=$uploadMb`""
    "set `"CFG_PRELOAD_THREADS=$preloadThreads`""
    "set `"CFG_DISPLAY=borderless`""
    "set `"CFG_LANG=tr`""
    "set `"CFG_OVERLAY=1`""
)

[IO.File]::WriteAllLines($OutFile, $lines, [Text.UTF8Encoding]::new($false))
