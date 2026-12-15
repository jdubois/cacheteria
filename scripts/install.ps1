# Install the Cacheteria engine from GitHub Releases on Windows.
#
#   irm https://github.com/jdubois/cacheteria/releases/latest/download/install.ps1 | iex
#
# Environment overrides:
#   CACHETERIA_VERSION      X.Y.Z, vX.Y.Z or edge (default: the release this script came from)
#   CACHETERIA_INSTALL_DIR  target directory (default: %LOCALAPPDATA%\Programs\cacheteria)
#
# The release workflow replaces the placeholders below when it publishes this
# script, so each release's installer installs that release's binaries.
# Everything runs inside a function so errors don't close a shell that used iex.

function Install-Cacheteria {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $releaseTag = '@CACHETERIA_RELEASE_TAG@'
    $repository = '@CACHETERIA_REPOSITORY@'
    if ($repository.StartsWith('@')) { $repository = 'jdubois/cacheteria' }

    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    # ARM64 Windows runs the x64 engine through emulation.
    if ($arch -ne 'AMD64' -and $arch -ne 'ARM64') {
        throw "cacheteria-install: no prebuilt engine for $arch; see https://github.com/$repository/blob/main/docs/build-from-source.md"
    }
    $asset = 'cacheteria-windows-x64.exe'

    if ($env:CACHETERIA_VERSION) {
        $tag = $env:CACHETERIA_VERSION
        if ($tag -ne 'edge' -and -not $tag.StartsWith('v')) { $tag = "v$tag" }
    } elseif ($releaseTag.StartsWith('@')) {
        $request = [Net.WebRequest]::Create("https://github.com/$repository/releases/latest")
        $request.Method = 'HEAD'
        $response = $request.GetResponse()
        try { $location = $response.ResponseUri.AbsolutePath } finally { $response.Close() }
        if ($location -notmatch '/releases/tag/([^/]+)$') { throw "cacheteria-install: could not find the latest release of $repository" }
        $tag = $Matches[1]
    } else {
        $tag = $releaseTag
    }

    $installDir = if ($env:CACHETERIA_INSTALL_DIR) { $env:CACHETERIA_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\cacheteria' }
    $base = "https://github.com/$repository/releases/download/$tag"
    $work = Join-Path ([IO.Path]::GetTempPath()) ("cacheteria-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        Write-Host "cacheteria-install: downloading $asset from $repository $tag"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile (Join-Path $work 'SHA256SUMS')
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset" -OutFile (Join-Path $work $asset)

        $expected = $null
        foreach ($line in Get-Content (Join-Path $work 'SHA256SUMS')) {
            $fields = -split $line
            if ($fields.Count -eq 2 -and ($fields[1] -eq $asset -or $fields[1] -eq "*$asset")) { $expected = $fields[0] }
        }
        if (-not $expected) { throw "cacheteria-install: $asset is not listed in SHA256SUMS for $tag" }
        $actual = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $work $asset)).Hash
        if ($actual -ne $expected) {
            throw "cacheteria-install: checksum mismatch for $asset ($tag): expected $expected, got $actual"
        }

        New-Item -ItemType Directory -Force -Path $installDir | Out-Null
        $target = Join-Path $installDir 'cacheteria.exe'
        try {
            Move-Item -Force -Path (Join-Path $work $asset) -Destination $target
        } catch {
            throw "cacheteria-install: could not write $target; stop any running cacheteria process and retry. $_"
        }
    } finally {
        Remove-Item -Recurse -Force -Path $work -ErrorAction SilentlyContinue
    }

    $version = & $target --version
    if ($LASTEXITCODE -ne 0) { throw "cacheteria-install: $target does not run on this machine" }
    Write-Host "cacheteria-install: installed $version to $target (checksum verified)"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @($userPath -split ';' | Where-Object { $_ })
    if ($entries -notcontains $installDir) {
        [Environment]::SetEnvironmentVariable('Path', (($entries + $installDir) -join ';'), 'User')
        Write-Host "cacheteria-install: added $installDir to your user PATH; open a new terminal to use it everywhere"
    }
    if (($env:Path -split ';') -notcontains $installDir) { $env:Path = "$installDir;$env:Path" }
}

Install-Cacheteria
