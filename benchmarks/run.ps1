<#
.SYNOPSIS
    Unified side-by-side benchmark runner comparing taut against egui, iced, Slint, GPUI,
    Dioxus, Tauri, Dear ImGui, and (optionally) gtk-rs (gtk4).

.DESCRIPTION
    1. Builds minimal 320x160 "Hello" apps with the size-optimized release profile from
       docs/costs-and-speed.md (opt-level="s", lto=true, codegen-units=1, panic="abort",
       strip=true) and measures stripped binary size + distinct crate count via `cargo tree`.
    2. Builds and runs headless/programmatic 1200x800 list speed benchmarks (100 / 1,000 /
       10,000 rows, both virtualized and plain scroll column) sequentially to avoid CPU
       contention.
    3. Writes structured results to benchmarks/results.json and prints summary tables.

.EXAMPLE
    .\benchmarks\run.ps1
    .\benchmarks\run.ps1 -SkipHello
    .\benchmarks\run.ps1 -Only taut,egui,slint
    .\benchmarks\run.ps1 -IncludeGtk4
#>
param(
    [switch]$SkipHello,
    [switch]$SkipSpeed,
    [switch]$IncludeGtk4,
    [int]$Jobs = 4,
    [string[]]$Only = @()
)

$ErrorActionPreference = "Continue"
$BenchRoot = Split-Path -Parent $MyInvocation.MyCommand.Path

function Should-Run([string]$Name) {
    if ($Only.Count -eq 0) { return $true }
    return ($Only -contains $Name)
}

function Get-CrateVersion([string]$ManifestPath, [string]$PkgName) {
    $treeOut = & cargo tree --manifest-path $ManifestPath --prefix none --depth 1 --format "{p}" 2>$null
    foreach ($line in $treeOut) {
        if ($line -match ("^" + [regex]::Escape($PkgName) + "\s+v([0-9][^\s]*)")) {
            return $Matches[1]
        }
    }
    return "unknown"
}

function Get-CrateCounts([string]$ManifestPath) {
    $allLines = & cargo tree --manifest-path $ManifestPath --prefix none --format "{p}" 2>$null |
        Where-Object { $_ -and ($_ -notmatch '^\s*$') } |
        Sort-Object -Unique
    $normLines = & cargo tree --manifest-path $ManifestPath --edges normal --prefix none --format "{p}" 2>$null |
        Where-Object { $_ -and ($_ -notmatch '^\s*$') } |
        Sort-Object -Unique
    $allCount = [Math]::Max(0, $allLines.Count - 1)
    $normCount = [Math]::Max(0, $normLines.Count - 1)
    return @{
        distinct_crates = $allCount
        normal_crates   = $normCount
        third_party     = [Math]::Max(0, $allCount - 1)
    }
}

$rustcVer = (& rustc --version 2>$null) -join ""
$cargoVer = (& cargo --version 2>$null) -join ""
$cpuName = (Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Name)
if (-not $cpuName) { $cpuName = $env:PROCESSOR_IDENTIFIER }
$cpuName = $cpuName.Trim()
$osVer = [System.Environment]::OSVersion.VersionString

Write-Host "========================================================================"
Write-Host " taut Side-by-Side Benchmark Suite"
Write-Host " Rust: $rustcVer | CPU: $cpuName"
Write-Host "========================================================================"

$helloSpecs = @(
    @{ id = "taut";   pkg = "taut";   bin = "hello-taut.exe";   optional = $false; note = "Zero dependencies; CPU renderer + native Win32 window + UI Automation" },
    @{ id = "imgui";  pkg = "imgui";  bin = "hello-imgui.exe";  optional = $false; note = "Core Dear ImGui C++ library only (no windowing or GPU renderer backend included)" },
    @{ id = "dioxus"; pkg = "dioxus"; bin = "hello-dioxus.exe"; optional = $false; note = "Desktop via system WebView2 (runtime not bundled in exe)" },
    @{ id = "tauri";  pkg = "tauri";  bin = "hello-tauri.exe";  optional = $false; note = "v2 with custom-protocol embedded HTML; uses system WebView2" },
    @{ id = "iced";   pkg = "iced";   bin = "hello-iced.exe";   optional = $false; note = "Default features (wgpu + tiny-skia)" },
    @{ id = "gpui";   pkg = "gpui";   bin = "hello-gpui.exe";   optional = $false; note = "gpui + gpui_platform (Direct3D 11 + AccessKit)" },
    @{ id = "egui";   pkg = "eframe"; bin = "hello-egui.exe";   optional = $false; note = "eframe default features (glow + wgpu + AccessKit)" },
    @{ id = "slint";  pkg = "slint";  bin = "hello-slint.exe";  optional = $false; note = "Default features (femtovg + software + AccessKit)" },
    @{ id = "gtk4";   pkg = "gtk4";   bin = "hello-gtk4.exe";   optional = $true;  note = "Optional: requires GTK 4 C development libraries and pkg-config on PATH" }
)

$helloResults = @()
if (-not $SkipHello) {
    Write-Host ""
    Write-Host "--- [1/2] Hello Size & Crate-Count Benchmarks ---"
    foreach ($spec in $helloSpecs) {
        $id = $spec.id
        if (-not (Should-Run $id)) { continue }

        if ($spec.optional -and (-not $IncludeGtk4)) {
            Write-Host ("  [SKIP] {0,-8} ({1})" -f $id, $spec.note)
            $helloResults += [ordered]@{
                library         = $id
                version         = "0.11.5"
                status          = "skipped"
                exe_bytes       = $null
                exe_kb          = $null
                distinct_crates = $null
                normal_crates   = $null
                third_party     = $null
                note            = $spec.note
            }
            continue
        }

        $dir = Join-Path $BenchRoot "hello\$id"
        $manifest = Join-Path $dir "Cargo.toml"
        Write-Host ("  [BUILD] hello-{0} ..." -f $id)
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & cargo build -j $Jobs --manifest-path $manifest --release 2>&1 | ForEach-Object { Write-Host "$_" }
        $exitCode = $LASTEXITCODE
        $sw.Stop()

        if ($exitCode -eq 0) {
            $exePath = Join-Path $dir ("target\release\" + $spec.bin)
            $bytes = (Get-Item $exePath).Length
            $kb = [Math]::Round($bytes / 1024.0, 1)
            $counts = Get-CrateCounts $manifest
            $ver = Get-CrateVersion $manifest $spec.pkg
            Write-Host ("  [OK]   {0,-8} v{1,-8} {2,8:N1} KB  ({3} crates, {4} third-party) [{5:N1}s]" -f $id, $ver, $kb, $counts.distinct_crates, $counts.third_party, $sw.Elapsed.TotalSeconds)
            $helloResults += [ordered]@{
                library         = $id
                version         = $ver
                status          = "ok"
                exe_bytes       = $bytes
                exe_kb          = $kb
                distinct_crates = $counts.distinct_crates
                normal_crates   = $counts.normal_crates
                third_party     = $counts.third_party
                build_secs      = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
                note            = $spec.note
            }
        } else {
            Write-Host ("  [FAIL] hello-{0} (exit code {1})" -f $id, $exitCode)
            $helloResults += [ordered]@{
                library         = $id
                version         = $null
                status          = "failed"
                exe_bytes       = $null
                exe_kb          = $null
                distinct_crates = $null
                normal_crates   = $null
                third_party     = $null
                note            = $spec.note
            }
        }
    }
}

$speedSpecs = @(
    @{ id = "taut";  bin = "speed-taut.exe" },
    @{ id = "imgui"; bin = "speed-imgui.exe" },
    @{ id = "egui";  bin = "speed-egui.exe" },
    @{ id = "slint"; bin = "speed-slint.exe" },
    @{ id = "iced";  bin = "speed-iced.exe" },
    @{ id = "gpui";  bin = "speed-gpui.exe" }
)

$speedResults = @()
if (-not $SkipSpeed) {
    Write-Host ""
    Write-Host "--- [2/2] Speed Benchmarks (1200x800, 100 / 1,000 / 10,000 rows) ---"
    # Phase A: build all speed binaries first so running happens on an idle machine
    $builtSpeed = @()
    foreach ($spec in $speedSpecs) {
        $id = $spec.id
        if (-not (Should-Run $id)) { continue }
        $dir = Join-Path $BenchRoot "speed\$id"
        $manifest = Join-Path $dir "Cargo.toml"
        Write-Host ("  [BUILD] speed-{0} ..." -f $id)
        & cargo build -j $Jobs --manifest-path $manifest --release 2>&1 | ForEach-Object { Write-Host "$_" }
        if ($LASTEXITCODE -eq 0) {
            $builtSpeed += @{ id = $id; exe = (Join-Path $dir ("target\release\" + $spec.bin)) }
        } else {
            Write-Host ("  [FAIL] speed-{0} build failed" -f $id)
            $speedResults += [ordered]@{
                library = $id
                status  = "build_failed"
                modes   = @()
            }
        }
    }

    # Phase B: run each speed binary sequentially
    foreach ($item in $builtSpeed) {
        $id = $item.id
        Write-Host ("  [RUN]   speed-{0} ..." -f $id)
        $rawJson = (& $item.exe --json) -join "`n"
        if ($LASTEXITCODE -eq 0 -and $rawJson) {
            $parsed = $rawJson | ConvertFrom-Json
            $speedResults += $parsed
            Write-Host ("  [OK]    speed-{0} ({1} cases)" -f $id, $parsed.modes.Count)
        } else {
            Write-Host ("  [FAIL]  speed-{0} run failed (exit code {1})" -f $id, $LASTEXITCODE)
            $speedResults += [ordered]@{
                library = $id
                status  = "run_failed"
                modes   = @()
            }
        }
    }
}

$nonHeadlessNotes = @(
    [ordered]@{
        library = "dioxus"
        reason  = "WebView2-based desktop renderer runs asynchronously out-of-process via IPC; no synchronous headless frame-stepping API for sub-millisecond hover/click/pixel benchmarks."
    },
    [ordered]@{
        library = "tauri"
        reason  = "WebView2-based webview shell renders DOM/CSS out-of-process in Chromium/Edge; not directly comparable in a synchronous Rust headless frame-step harness."
    },
    [ordered]@{
        library = "gtk4"
        reason  = "Requires GTK 4 C development libraries and pkg-config (not installed on this Windows host); included as an optional hello crate in benchmarks/hello/gtk4."
    }
)

$output = [ordered]@{
    generated_at = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    environment  = [ordered]@{
        os    = $osVer
        cpu   = $cpuName
        rustc = $rustcVer
        cargo = $cargoVer
    }
    hello        = $helloResults
    speed        = $speedResults
    notes        = $nonHeadlessNotes
}

$jsonPath = Join-Path $BenchRoot "results.json"
$jsonText = $output | ConvertTo-Json -Depth 10
[System.IO.File]::WriteAllText($jsonPath, $jsonText, (New-Object System.Text.UTF8Encoding($false)))
Write-Host ""
Write-Host "Wrote structured results to: $jsonPath"

# Summary tables
if ($helloResults.Count -gt 0) {
    Write-Host ""
    Write-Host "=== Hello Size & Crate Count (opt-level=s, lto=true, cgu=1, panic=abort, strip=true) ==="
    Write-Host ("{0,-10} {1,-10} {2,10} {3,12} {4,14} {5,12}" -f "Library", "Version", "Status", "Size (KB)", "Crates (all)", "3rd-Party")
    Write-Host ("-" * 74)
    foreach ($h in $helloResults) {
        $sz = if ($null -ne $h.exe_kb) { "{0:N1}" -f $h.exe_kb } else { "-" }
        $dc = if ($null -ne $h.distinct_crates) { "{0}" -f $h.distinct_crates } else { "-" }
        $tp = if ($null -ne $h.third_party) { "{0}" -f $h.third_party } else { "-" }
        $ver = if ($h.version) { $h.version } else { "-" }
        Write-Host ("{0,-10} {1,-10} {2,10} {3,12} {4,14} {5,12}" -f $h.library, $ver, $h.status, $sz, $dc, $tp)
    }
}

if ($speedResults.Count -gt 0) {
    foreach ($mode in @("virtualized", "plain")) {
        Write-Host ""
        Write-Host ("=== Speed Benchmark: {0} list (1200x800, best of N runs) ===" -f $mode)
        Write-Host ("{0,-10} {1,-14} {2,7} {3,12} {4,12} {5,13} {6,14}" -f "Library", "Ends At", "Rows", "Hover (us)", "Click (us)", "Redraw (us)", "Quiet (ns)")
        Write-Host ("-" * 88)
        foreach ($s in $speedResults) {
            if (-not $s.modes) { continue }
            foreach ($m in $s.modes) {
                if ($m.mode -ne $mode) { continue }
                Write-Host ("{0,-10} {1,-14} {2,7} {3,12:N1} {4,12:N1} {5,13:N1} {6,14:N1}" -f $s.library, $s.ends_at, $m.rows, $m.hover_us, $m.click_us, $m.full_redraw_us, $m.quiet_move_ns)
            }
        }
    }
}
