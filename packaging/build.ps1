#requires -Version 7.4
<#
.SYNOPSIS
  Builds the release packages of Simple Git Desktop from this checkout.

.DESCRIPTION
  For each runtime: dotnet publish (self-contained, the publish configuration below), remove debug symbols, rename the
  apphost to SimpleGitDesktop(.exe), lay out the package, write the archive with a fixed entry order, fixed
  timestamps (the commit time) and explicit Unix modes, and write <package>.manifest.json next to it.

    win-x64    SimpleGitDesktop-<version>-win-x64.zip      folder + README.txt
    linux-x64  SimpleGitDesktop-<version>-linux-x64.tar.gz app/, launcher, .desktop, hicolor icons, install.sh/uninstall.sh
    osx-arm64  SimpleGitDesktop-<version>-osx-arm64.zip    "Simple Git Desktop.app" (arm64-only, ad-hoc signed) + README.txt

  The macOS bundle is thinned, signed (rcodesign) and zipped by packaging/macos/sign-and-zip.sh in the simplegit-packager
  Docker image (packaging/docker/packager.Dockerfile, built on first use), or natively with -NoDocker when rcodesign,
  llvm-lipo, llvm-otool, file, zip, unzip and python3 are on PATH. The Linux archive is written by this script
  (System.Formats.Tar) and its listing is checked with GNU tar in the same image (or natively).

  Build the Windows package on Windows: icon and version resources are written into the apphost only there.

  Then the installers, each from its portable package by packaging/installers/<os>.ps1 (skip them with -NoInstallers):

    win-x64    SimpleGitDesktop-<version>-win-x64.msi       per-user MSI (WiX 5; Windows only)
               SimpleGitDesktop-<version>-win-x64.msix      Microsoft Store package (makeappx; Windows only)
    osx-arm64  SimpleGitDesktop-<version>-osx-arm64.dmg     disk image (libdmg-hfsplus in Docker)
    linux-x64  simple-git-desktop_<version>_amd64.deb, simple-git-desktop-<version>-1.x86_64.rpm,
               simple-git-desktop-<version>-1-x86_64.pkg.tar.zst   (nFPM in Docker)

  SHA256SUMS lists every package and installer in the version folder.

  -Edition rust packages the GPUI (Rust) app instead of the .NET one, with the same names, identities, icons and
  layout (docs/PACKAGING.md, "The Rust edition"). The Rust app cannot be cross-compiled, so it is built on the system
  it is for (win-x64 on Windows, linux-x64 on Linux, osx-arm64 on an Apple-silicon Mac) with
  `cargo build --profile dist`, or -Binary names a finished executable. The macOS bundle is signed and zipped by
  packaging/rust/macos-sign-and-zip.sh with the Mac's own tools, and its DMG built by packaging/rust/macos-dmg.sh.

.EXAMPLE
  pwsh packaging/build.ps1                      # all three, version from the project file
  pwsh packaging/build.ps1 -Runtime linux-x64 -Version 0.33.1
#>
[CmdletBinding()]
param(
    [ValidateSet('win-x64', 'linux-x64', 'osx-arm64', 'all')] [string] $Runtime = 'all',
    [string] $Version,
    [string] $OutputRoot,
    [string] $BundleId = 'io.github.vladimirmoushkov.simplegitdesktop',
    [string] $PackagerImage = 'simplegit-packager:1',
    [switch] $NoDocker,
    [switch] $NoInstallers,
    [switch] $KeepStage,
    [ValidateSet('csharp', 'rust')] [string] $Edition = 'csharp',
    [string] $Binary
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'lib/Packaging.psm1') -Force

# ---------------------------------------------------------------- publish configuration
# Chosen by measured startup (docs/PACKAGING.md, "Publish configuration"). Every package uses the same settings.
# ReadyToRun composite (framework + app in one image), TieredCompilation and TieredPGO left on (the project's
# TieredPGO=true). Rejected: plain ReadyToRun (~340 ms slower start), TieredPGO off (no consistent gain on top of
# composite), TieredCompilation off (~230 ms slower), trimming (trim warnings; crashes on settings JSON).
$PublishProperties = [ordered]@{
    PublishReadyToRun = 'true'
    PublishReadyToRunComposite = 'true'
    PublishTrimmed = 'false'
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$project = Join-Path $root 'src/SimpleGit.Desktop/SimpleGit.Desktop.csproj'
$assemblyName = 'SimpleGit.Desktop'
$exeName = 'SimpleGitDesktop'
$wmClass = 'SimpleGit.Desktop'   # X11 WM_CLASS Avalonia sets (entry assembly name), for StartupWMClass
$runtimes = if ($Runtime -eq 'all') { @('win-x64', 'linux-x64', 'osx-arm64') } else { @($Runtime) }
$rust = $Edition -eq 'rust'
if ($rust) {
    $hostRuntime = if ($IsWindows) { 'win-x64' } elseif ($IsLinux) { 'linux-x64' } elseif ($IsMacOS) { 'osx-arm64' } else { throw 'Unknown system' }
    if ($Binary) {
        if ($Runtime -eq 'all') { throw '-Binary is one executable: name its -Runtime.' }
        if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw "-Binary $Binary does not exist" }
        $Binary = (Resolve-Path -LiteralPath $Binary).Path
    } elseif ($Runtime -eq 'all') { $runtimes = @($hostRuntime) }
    elseif ($Runtime -ne $hostRuntime) { throw "The Rust edition is built on the system it is for: $Runtime needs $(@{ 'win-x64' = 'Windows'; 'linux-x64' = 'Linux'; 'osx-arm64' = 'macOS' }[$Runtime]) (or -Binary with a finished executable)." }
}
$wmClass = if ($rust) { 'simple-git-desktop' } else { $wmClass }   # GPUI's app id (crates/sgd_app/src/app.rs), also the Wayland app id
$icoPath = Join-Path $root 'packaging/windows/SimpleGitDesktop.ico'   # the app icon, the same bytes as the C# project's

if (-not $Version) {
    if ($rust) {
        # [workspace.package] version in Cargo.toml: the product version, the same as <Version> while both apps exist.
        $match = Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version = "([^"]+)"' | Select-Object -First 1
        if (-not $match) { throw 'No -Version given and no version in Cargo.toml' }
    } else {
        $match = Select-String -LiteralPath $project -Pattern '<Version>([^<]+)</Version>' | Select-Object -First 1
        if (-not $match) { throw "No -Version given and no <Version> in $project" }
    }
    $Version = $match.Matches[0].Groups[1].Value
}
if ($Version -notmatch '^(\d+\.\d+\.\d+)(-[0-9A-Za-z.-]+)?$') { throw "Version '$Version' is not major.minor.patch[-suffix]" }
$numericVersion = $Matches[1]
if (-not $OutputRoot) { $OutputRoot = Join-Path $root 'artifacts/packages' }
$out = Join-Path $OutputRoot $Version
New-Item -ItemType Directory -Force $out | Out-Null
$out = (Resolve-Path $out).Path

function Invoke-Native([string] $File, [string[]] $Arguments, [string] $Log) {
    if ($Log) { & $File @Arguments 2>&1 | Tee-Object -FilePath $Log -Append | Out-Null }
    else { & $File @Arguments }
    if ($LASTEXITCODE -ne 0) {
        if ($Log -and (Test-Path -LiteralPath $Log)) { Write-Host "---- last lines of ${Log}:"; Get-Content -LiteralPath $Log -Tail 40 | ForEach-Object { Write-Host "  | $_" } }
        throw "$File $($Arguments -join ' ') failed with exit code $LASTEXITCODE$(if ($Log) { " (see $Log)" })"
    }
}

# ---------------------------------------------------------------- source facts
$commit = (& git -C $root rev-parse HEAD).Trim()
$commitShort = $commit.Substring(0, 10)
$dirty = [bool](& git -C $root status --porcelain --untracked-files=no)
$epoch = [long](& git -C $root log -1 --format=%ct).Trim()
$sdkVersion = if ($rust) { ((& rustc --version) -join ' ').Trim() } else { (& dotnet --version).Trim() }
$buildTime = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
Write-Host "Simple Git Desktop $Version ($Edition edition) from $commitShort$(if ($dirty) { ' (uncommitted changes)' }), $(if ($rust) { 'rustc' } else { 'SDK' }) $sdkVersion -> $out"

$docker = $null
function Initialize-Packager {
    if ($NoDocker) { return }
    if ($script:docker) { return }
    $script:docker = (Get-Command docker -ErrorAction SilentlyContinue)?.Source
    if (-not $script:docker) { throw 'Docker is needed for the macOS signing and the archive checks (or use -NoDocker on Linux/macOS with the tools on PATH).' }
    & $script:docker image inspect $PackagerImage *> $null
    if ($LASTEXITCODE -ne 0) {
        Write-Host "Building the $PackagerImage image"
        Invoke-Native $script:docker @('build', '-q', '-t', $PackagerImage, '-f', (Join-Path $PSScriptRoot 'docker/packager.Dockerfile'), (Join-Path $PSScriptRoot 'docker'))
    }
}

<#
The command line that runs $Command in the packager image, with the packaging folder at /scripts and $Mounts
(host path -> container path, optionally suffixed ":ro"); with -NoDocker the container paths are mapped back.
#>
function Get-PackagerCommand([hashtable] $Mounts, [string[]] $Command) {
    if ($NoDocker) {
        $mapped = foreach ($part in $Command) {
            $value = $part
            foreach ($key in $Mounts.Keys) { $value = $value.Replace(($Mounts[$key] -replace ':ro$', ''), $key) }
            $value.Replace('/scripts', $PSScriptRoot)
        }
        return , @($mapped)
    }
    $arguments = @($script:docker, 'run', '--rm', '-v', "${PSScriptRoot}:/scripts:ro")
    foreach ($key in $Mounts.Keys) { $arguments += @('-v', "${key}:$($Mounts[$key])") }
    return , @($arguments + @($PackagerImage) + $Command)
}
function Invoke-Packager([hashtable] $Mounts, [string[]] $Command, [string] $Log) {
    $line = Get-PackagerCommand $Mounts $Command
    Invoke-Native $line[0] @($line | Select-Object -Skip 1) $Log
}
function Invoke-PackagerOutput([hashtable] $Mounts, [string[]] $Command) {
    $line = Get-PackagerCommand $Mounts $Command
    $output = & $line[0] @($line | Select-Object -Skip 1)
    if ($LASTEXITCODE -ne 0) { throw "$($Command -join ' ') failed with exit code $LASTEXITCODE" }
    return ($output -join "`n")
}

<#
The Rust edition's "publish folder": SimpleGitDesktop(.exe) (built with `cargo build --profile dist`, or the -Binary
given) and licenses/ (staged by tools/gpui/licences.py: the project's licence and notices, every crate's licence text, the fonts' and icons' licences). The app embeds its fonts and icons, so nothing else ships beside the executable.
#>
function Publish-RustApp([string] $Rid, [string] $Publish, [string] $Log) {
    New-Item -ItemType Directory -Force $Publish | Out-Null
    $suffix = if ($Rid -like 'win-*') { '.exe' } else { '' }
    $source = $Binary
    if (-not $source) {
        # The commit goes into --version and the Windows version resources (crates/sgd_app/build.rs). Paths in the
        # executable (panic messages, debug records) are rewritten so no build machine's folder names are in it.
        $env:SGD_COMMIT = "$commitShort$(if ($dirty) { '.dirty' })"
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo' }
        $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$root=/_", "--remap-path-prefix=$cargoHome=/cargo") -join [char]0x1f
        # The C code built by the -sys crates (libgit2, tree-sitter) puts __FILE__ into assertion messages: the same
        # rewrite for the C compiler, which the cc crate reads from CFLAGS.
        # The target's own variable (`CFLAGS_x86_64_pc_windows_msvc`): a plain CFLAGS would replace the flags OpenSSL's
        # build sets for itself (including /O2) instead of adding to them. The trailing space keeps the last backslash of
        # a folder from continuing the line in a makefile.
        $hostTriple = ((& rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value).Trim()
        $cflagsName = 'CFLAGS_' + $hostTriple.Replace('-', '_')
        $cflags = if ($IsWindows) { "/d1trimfile:$cargoHome\ /d1trimfile:$root\ " } else { "-ffile-prefix-map=$cargoHome=/cargo -ffile-prefix-map=$root=/_" }
        Set-Item -Path "Env:$cflagsName" -Value $cflags
        Push-Location $root
        try {
            # The shipped build starts no Git program: sgd_core's command-git feature (tests only) must be off.
            Invoke-Native 'bash' @('tools/nogit/check-command-git-off.sh') $Log
            Invoke-Native 'cargo' @('build', '--profile', 'dist', '--locked', '-p', 'sgd_app') $Log
        }
        finally { Pop-Location; Remove-Item Env:SGD_COMMIT, Env:CARGO_ENCODED_RUSTFLAGS, "Env:$cflagsName" -ErrorAction SilentlyContinue }
        $source = Join-Path $root "target/dist/simple-git-desktop$suffix"
        # OpenSSL's configure writes its build folder into libcrypto as text: overwrite it, and fail if any folder is left.
        & (Join-Path $PSScriptRoot 'clear-build-paths.ps1') -File $source -Folder @($root, $cargoHome)
    }
    if (-not (Test-Path -LiteralPath $source)) { throw "[$Rid] the executable $source is missing" }
    Copy-Item -LiteralPath $source -Destination (Join-Path $Publish "$exeName$suffix")

    # The licence folder comes from tools/gpui/licences.py (Python 3 and the repository only): LICENSE, NOTICE,
    # THIRD-PARTY-NOTICES.md, THIRD-PARTY-LICENSES.txt (every crate with its licence text), and the font and icon licences.
    $python = (Get-Command @($(if ($IsWindows) { 'python', 'python3' } else { 'python3', 'python' })) -ErrorAction SilentlyContinue | Select-Object -First 1)?.Source
    if (-not $python) { throw "[$Rid] Python 3 is needed to stage the licences (tools/gpui/licences.py)" }
    Invoke-Native $python @((Join-Path $root 'tools/gpui/licences.py'), 'stage', (Join-Path $Publish 'licenses')) $Log
}

# ---------------------------------------------------------------- per runtime
$built = @()
foreach ($rid in $runtimes) {
    $name = "SimpleGitDesktop-$Version-$rid"
    $log = Join-Path $out "build-$rid.log"
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    foreach ($old in Get-ChildItem -LiteralPath $out -Filter "$name.*") { Remove-Item -LiteralPath $old.FullName -Force }
    $stage = Join-Path $out ".stage/$rid"
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    $publish = Join-Path $root "artifacts/build/packaging/publish/$rid"
    if (Test-Path $publish) { Remove-Item -Recurse -Force $publish }

    $hostSuffix = if ($rid -like 'win-*') { '.exe' } else { '' }
    if ($rust) {
        Write-Host "[$rid] $(if ($Binary) { 'binary' } else { 'cargo build --profile dist' })"
        Publish-RustApp -Rid $rid -Publish $publish -Log $log
        $facts = [ordered]@{
            product = 'Simple Git Desktop'
            edition = 'rust'
            version = $Version
            runtime = $rid
            commit = $commit
            commitDirty = $dirty
            commitTimeUtc = [DateTimeOffset]::FromUnixTimeSeconds($epoch).UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
            buildTimeUtc = $buildTime
            buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
            rustVersion = $sdkVersion
            cargoProfile = $(if ($Binary) { 'prebuilt (-Binary)' } else { 'dist' })
            selfContained = $true
            executable = $null
        }
    } else {
    Write-Host "[$rid] publish"
    $arguments = @('publish', $project, '-c', 'Release', '-r', $rid, '--self-contained', '-o', $publish,
        '--artifacts-path', (Join-Path $root 'artifacts/build/packaging/msbuild'), '-nologo',
        "-p:Version=$Version", '-p:ContinuousIntegrationBuild=true')
    foreach ($key in $PublishProperties.Keys) { $arguments += "-p:$key=$($PublishProperties[$key])" }
    Invoke-Native 'dotnet' $arguments $log

    # Debug symbols are not needed at runtime (libSkiaSharp.pdb alone is 80 MB). The project's
    # RemoveNativeSymbolsFromPublish target removes top-level *.pdb; this catches every other place and kind.
    $symbols = Get-ChildItem -LiteralPath $publish -Recurse -File | Where-Object { $_.Extension -in '.pdb', '.dbg', '.debug' }
    foreach ($file in $symbols) { Add-Content $log "removed symbol file $($file.FullName) ($($file.Length) bytes)"; Remove-Item -LiteralPath $file.FullName }
    Get-ChildItem -LiteralPath $publish -Recurse -Directory -Filter '*.dSYM' | Remove-Item -Recurse -Force
    # LTTng tracing provider: needs liblttng-ust, which desktop systems rarely have; the runtime only tries to load it
    # and carries on without it, so shipping it adds an unresolvable dependency and nothing else.
    $lttng = Join-Path $publish 'libcoreclrtraceptprovider.so'
    if (Test-Path $lttng) { Add-Content $log "removed $lttng (LTTng provider)"; Remove-Item -LiteralPath $lttng }

    $apphost = Join-Path $publish "$assemblyName$hostSuffix"
    if (-not (Test-Path $apphost)) { throw "[$rid] apphost $apphost is missing" }
    Move-Item -LiteralPath $apphost -Destination (Join-Path $publish "$exeName$hostSuffix")

    $runtimeConfig = Get-Content (Join-Path $publish "$assemblyName.runtimeconfig.json") -Raw | ConvertFrom-Json
    $deps = Get-Content (Join-Path $publish "$assemblyName.deps.json") -Raw | ConvertFrom-Json -AsHashtable
    $avalonia = ($deps['libraries'].Keys | Where-Object { $_ -like 'Avalonia/*' } | Select-Object -First 1) -replace '^Avalonia/', ''
    $dotnetRuntime = @($runtimeConfig.runtimeOptions.includedFrameworks | Where-Object name -eq 'Microsoft.NETCore.App')[0].version
    $facts = [ordered]@{
        product = 'Simple Git Desktop'
        version = $Version
        runtime = $rid
        commit = $commit
        commitDirty = $dirty
        commitTimeUtc = [DateTimeOffset]::FromUnixTimeSeconds($epoch).UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
        buildTimeUtc = $buildTime
        buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
        dotnetSdkVersion = $sdkVersion
        dotnetRuntimeVersion = $dotnetRuntime
        avaloniaVersion = $avalonia
        publishProperties = $PublishProperties
        selfContained = $true
        executable = $null
    }
    }

    $packageRoot = Join-Path $stage $name
    New-Item -ItemType Directory -Force $packageRoot | Out-Null
    $tokens = @{ VERSION = $Version; VERSION_NUMERIC = $numericVersion; COMMIT = "$commit$(if ($dirty) { ' (with uncommitted changes)' })";
                 COMMIT_SHORT = $commitShort; BUNDLE_ID = $BundleId; WMCLASS = $wmClass; MIN_MACOS = '@MIN_MACOS@'; MIN_MACOS_TEXT = '@MIN_MACOS@' }

    switch ($rid) {
        'win-x64' {
            Copy-Item -Recurse (Join-Path $publish '*') $packageRoot
            Copy-TextTemplate (Join-Path $PSScriptRoot $(if ($rust) { 'rust/README.windows.txt' } else { 'windows/README.txt' })) (Join-Path $packageRoot 'README.txt') $tokens "`r`n"
            $exe = Join-Path $packageRoot "$exeName.exe"
            if ($IsWindows) {
                $info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
                Add-Type -AssemblyName System.Drawing
                $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exe)
                $facts['windowsResources'] = [ordered]@{
                    productName = $info.ProductName; fileDescription = $info.FileDescription
                    fileVersion = $info.FileVersion; productVersion = $info.ProductVersion
                    iconPresent = ($null -ne $icon)
                }
                if ($info.ProductName -ne 'Simple Git Desktop' -or -not $info.ProductVersion.StartsWith($Version)) {
                    throw "[$rid] version resources are wrong: $($info.ProductName) $($info.ProductVersion)"
                }
            } else {
                Write-Warning '[win-x64] built outside Windows: the apphost has no icon and no version resources.'
                $facts['windowsResources'] = 'not written (built outside Windows)'
            }
            $facts['executable'] = "$name/$exeName.exe"
            $package = Join-Path $out "$name.zip"
            Write-Host "[$rid] zip"
            Write-DeterministicZip -SourceDir $packageRoot -RootName $name -ZipPath $package -Epoch $epoch
        }
        'linux-x64' {
            Copy-Item -Recurse $publish (Join-Path $packageRoot 'app')
            Initialize-Packager
            $glibc = (Invoke-PackagerOutput @{ $publish = '/in:ro' } @('sh', '/scripts/linux/glibc-floor.sh', '/in')).Trim()
            if ($glibc -notmatch '^\d+\.\d+') { throw "[$rid] could not determine the glibc floor ($glibc)" }
            $facts['glibcFloor'] = $glibc
            $tokens['GLIBC'] = $glibc
            $tokens['RUNTIME_PACKAGES'] = (Get-Content (Join-Path $PSScriptRoot $(if ($rust) { 'rust/runtime-packages.txt' } else { 'linux/runtime-packages.txt' })) |
                Where-Object { $_ -match '^[a-z]' } | ForEach-Object { "    $_" }) -join "`n"
            Copy-TextTemplate (Join-Path $PSScriptRoot 'linux/simple-git-desktop') (Join-Path $packageRoot 'simple-git-desktop') $tokens
            Copy-TextTemplate (Join-Path $PSScriptRoot 'linux/install.sh') (Join-Path $packageRoot 'install.sh') $tokens
            Copy-TextTemplate (Join-Path $PSScriptRoot 'linux/uninstall.sh') (Join-Path $packageRoot 'uninstall.sh') $tokens
            Copy-TextTemplate (Join-Path $PSScriptRoot $(if ($rust) { 'rust/README.linux.txt' } else { 'linux/README.txt' })) (Join-Path $packageRoot 'README.txt') $tokens
            Copy-TextTemplate (Join-Path $PSScriptRoot 'linux/simple-git-desktop.desktop') (Join-Path $packageRoot 'share/applications/simple-git-desktop.desktop') $tokens
            $images = Get-IcoPngImages $icoPath
            foreach ($size in 16, 24, 32, 48, 64, 96, 128, 256) {
                if (-not $images.Contains($size)) { continue }
                $dir = Join-Path $packageRoot "share/icons/hicolor/${size}x$size/apps"
                New-Item -ItemType Directory -Force $dir | Out-Null
                [System.IO.File]::WriteAllBytes((Join-Path $dir 'simple-git-desktop.png'), [byte[]]$images[$size])
            }
            $facts['executable'] = "$name/app/$exeName"
            $package = Join-Path $out "$name.tar.gz"
            Write-Host "[$rid] tar.gz"
            Write-DeterministicTarGz -SourceDir $packageRoot -RootName $name -TarPath $package -Epoch $epoch
            # Check the archive with GNU tar: modes, owners and the executables.
            Initialize-Packager
            $listing = Join-Path $out "$name.listing.txt"
            Invoke-Packager @{ $out = '/out' } @('sh', '/scripts/linux/check-archive.sh', "/out/$name.tar.gz", $name) $listing
        }
        'osx-arm64' {
            $app = Join-Path $packageRoot 'Simple Git Desktop.app'
            $contents = Join-Path $app 'Contents'
            New-Item -ItemType Directory -Force (Join-Path $contents 'Resources'), (Join-Path $contents 'MacOS') | Out-Null
            if ($rust) {
                # One Mach-O (SimpleGitDesktop) in MacOS, the licences with the other resources: nothing to link or move.
                Copy-Item -LiteralPath (Join-Path $publish $exeName) -Destination (Join-Path $contents 'MacOS')
                Copy-Item -Recurse (Join-Path $publish 'licenses') (Join-Path $contents 'Resources/licenses')
            } else {
                Remove-Item -Recurse -Force (Join-Path $contents 'MacOS')
                Copy-Item -Recurse $publish (Join-Path $contents 'MacOS')
            }
            Copy-TextTemplate (Join-Path $PSScriptRoot 'macos/Info.plist') (Join-Path $contents 'Info.plist') $tokens
            [System.IO.File]::WriteAllText((Join-Path $contents 'PkgInfo'), 'APPL????')
            # The approved icon (design/icon/README.md), copied as it is; Info.plist's CFBundleIconFile names this file.
            $icns = Join-Path $PSScriptRoot 'macos/SimpleGitDesktop.icns'
            Copy-Item -LiteralPath $icns -Destination (Join-Path $contents 'Resources/SimpleGitDesktop.icns')
            Add-Content $log "icns: packaging/macos/SimpleGitDesktop.icns, sha256 $(Get-Sha256 $icns)"
            Copy-TextTemplate (Join-Path $PSScriptRoot $(if ($rust) { 'rust/README.macos.txt' } else { 'macos/README.txt' })) (Join-Path $packageRoot 'README.txt') $tokens
            $facts['executable'] = "$name/Simple Git Desktop.app/Contents/MacOS/$exeName"
            $facts['bundleIdentifier'] = $BundleId
            $package = Join-Path $out "$name.zip"
            $report = "$name.verify.txt"
            if ($rust) {
                # With the Mac's own tools (codesign, ditto, zip): the Rust app cannot be built anywhere else, so the
                # bundle is finished where it was built, without Docker.
                $facts['signature'] = 'ad-hoc (codesign), not notarized'
                Write-Host "[$rid] sign, zip"
                $env:SGD_TRACE = '1'
                # A syntax check first: macOS's sh is bash 3.2, which rejects some forms newer shells accept, and a script
                # that does not parse ends with a status the EXIT trap cannot always report.
                Invoke-Native 'sh' @('-n', (Join-Path $PSScriptRoot 'rust/macos-sign-and-zip.sh'))
                Invoke-Native 'sh' @((Join-Path $PSScriptRoot 'rust/macos-sign-and-zip.sh'), $stage, $package, "$epoch", (Join-Path $out $report)) $log
                if (-not (Test-Path -LiteralPath $package)) {
                    Write-Host "---- $log"; Get-Content -LiteralPath $log -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  | $_" }
                    throw "[$rid] macos-sign-and-zip.sh ended without writing $package"
                }
            } else {
                $facts['signature'] = 'ad-hoc (rcodesign), not notarized'
                Write-Host "[$rid] thin, sign, zip"
                Initialize-Packager
                Invoke-Packager @{ $stage = '/stage'; $out = '/out' } @('sh', '/scripts/macos/sign-and-zip.sh', '/stage', "/out/$name.zip", "$epoch", "/out/$report") $log
            }
            $facts['staticVerification'] = $report
        }
    }

    $manifest = Join-Path $out "$name.manifest.json"
    $header = Write-PackageManifest -Package $package -ManifestPath $manifest -Facts $facts
    if (-not $KeepStage) { Remove-Item -Recurse -Force $stage }
    $built += [pscustomobject]@{ Runtime = $rid; Package = $package; Size = $header.package.size; Sha256 = $header.package.sha256; Files = $header.fileCount; Unpacked = $header.unpackedSize }
    Write-Host ("[{0}] {1}  {2:N1} MB  {3} files ({4:N1} MB unpacked)  sha256 {5}" -f $rid, (Split-Path $package -Leaf), ($header.package.size / 1MB), $header.fileCount, ($header.unpackedSize / 1MB), $header.package.sha256)
}
if (-not $KeepStage -and (Test-Path (Join-Path $out '.stage'))) { Remove-Item -Recurse -Force (Join-Path $out '.stage') }

# ---------------------------------------------------------------- installers
# Each script checks its portable package against the manifest, builds, reads its output back and writes a sidecar
# manifest. They run as separate processes so a failure stops the build with that script's own message.
if (-not $NoInstallers) {
    $pwsh = (Get-Process -Id $PID).Path
    foreach ($item in $built) {
        if ($rust -and $item.Runtime -eq 'osx-arm64') {
            Write-Host '[osx-arm64] disk image (rust/macos-dmg.sh)'
            $dmg = Join-Path $out ("SimpleGitDesktop-$Version-osx-arm64.dmg")
            Remove-Item -LiteralPath $dmg, "$dmg.manifest.json" -ErrorAction SilentlyContinue
            $env:SGD_TRACE = '1'
            Invoke-Native 'sh' @('-n', (Join-Path $PSScriptRoot 'rust/macos-dmg.sh'))
            Invoke-Native 'sh' @((Join-Path $PSScriptRoot 'rust/macos-dmg.sh'), $item.Package, $dmg, "$epoch", 'Simple Git Desktop', "$dmg.verify.txt") (Join-Path $out 'build-osx-arm64.log')
            if (-not (Test-Path -LiteralPath $dmg)) { throw "[osx-arm64] macos-dmg.sh ended without writing $dmg" }
            $sidecar = [ordered]@{
                schema = 'simplegit-package-manifest/1'; product = 'Simple Git Desktop'; edition = 'rust'; version = $Version; runtime = 'osx-arm64'
                commit = $commit; commitDirty = $dirty; format = 'UDIF read-only, zlib-compressed (UDZO), HFS+'
                source = [ordered]@{ file = (Split-Path $item.Package -Leaf); sha256 = $item.Sha256 }
                verification = (Split-Path "$dmg.verify.txt" -Leaf)
                package = [ordered]@{ file = (Split-Path $dmg -Leaf); size = (Get-Item -LiteralPath $dmg).Length; sha256 = (Get-Sha256 $dmg) }
            }
            [System.IO.File]::WriteAllText("$dmg.manifest.json", (($sidecar | ConvertTo-Json -Depth 5) + "`n"), [System.Text.UTF8Encoding]::new($false))
            continue
        }
        $installer = @{ 'win-x64' = 'windows.ps1'; 'osx-arm64' = 'macos.ps1'; 'linux-x64' = 'linux.ps1' }[$item.Runtime]
        if ($item.Runtime -eq 'win-x64' -and -not $IsWindows) { Write-Warning '[win-x64] the MSI is built on Windows only: skipped'; continue }
        Write-Host "[$($item.Runtime)] installer ($installer)"
        & $pwsh -NoProfile -NonInteractive -File (Join-Path $PSScriptRoot "installers/$installer") -Archive $item.Package -OutputDirectory $out
        if ($LASTEXITCODE -ne 0) { throw "[$($item.Runtime)] installers/$installer failed with exit code $LASTEXITCODE" }
        if ($item.Runtime -eq 'win-x64') {
            Write-Host '[win-x64] Microsoft Store package (windows/msix/build-msix.ps1)'
            & $pwsh -NoProfile -NonInteractive -File (Join-Path $PSScriptRoot 'windows/msix/build-msix.ps1') -Archive $item.Package -OutputDirectory $out
            if ($LASTEXITCODE -ne 0) { throw "[win-x64] windows/msix/build-msix.ps1 failed with exit code $LASTEXITCODE" }
        }
    }
}

# SHA256SUMS over every package and installer in the version folder (sha256sum -c compatible). Test MSIs
# (-TestVersion, "-test.msi") are never listed.
$sums = Get-ChildItem -LiteralPath $out -File |
    Where-Object { $_.Name -cmatch '^SimpleGitDesktop-.*\.(zip|tar\.gz|msi|msix|dmg)$' -or $_.Name -cmatch '^simple-git-desktop[_-].*\.(deb|rpm|pkg\.tar\.zst)$' } |
    Where-Object { $_.Name -notlike '*-test.msi' } | Sort-Object Name -CaseSensitive |
    ForEach-Object { "$(Get-Sha256 $_.FullName)  $($_.Name)" }
[System.IO.File]::WriteAllText((Join-Path $out 'SHA256SUMS'), (($sums -join "`n") + "`n"))
$built | Format-Table Runtime, @{ n = 'Package'; e = { Split-Path $_.Package -Leaf } }, @{ n = 'MB'; e = { '{0:N1}' -f ($_.Size / 1MB) } }, Files, Sha256 -AutoSize | Out-String -Width 200 | Write-Host
