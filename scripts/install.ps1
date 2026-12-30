# Installs the Skein CLI for the current user on Windows 10, 11 or Server. No admin rights needed.
#   irm https://raw.githubusercontent.com/paulsperfectpc/Skein/main/scripts/install.ps1 | iex
# Options: $env:SKEIN_VERSION, $env:SKEIN_INSTALL_DIR, $env:SKEIN_DOWNLOAD_URL
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'  # The progress bar makes Windows PowerShell downloads crawl.
    [Net.ServicePointManager]::SecurityProtocol =
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $asset = 'skein-windows-x64.zip'
    $releases = 'https://github.com/paulsperfectpc/Skein/releases'
    $url = "$releases/latest/download"
    if ($env:SKEIN_VERSION) { $url = "$releases/download/v$($env:SKEIN_VERSION -replace '^v')" }
    if ($env:SKEIN_DOWNLOAD_URL) { $url = $env:SKEIN_DOWNLOAD_URL }
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\Skein'
    if ($env:SKEIN_INSTALL_DIR) { $dir = $env:SKEIN_INSTALL_DIR }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        Write-Host "Downloading $asset"
        Invoke-WebRequest -UseBasicParsing "$url/$asset" -OutFile "$tmp\$asset"
        Invoke-WebRequest -UseBasicParsing "$url/SHA256SUMS.txt" -OutFile "$tmp\sums"

        $line = Get-Content "$tmp\sums" | Where-Object { $_ -match "\s\*?$([regex]::Escape($asset))$" } | Select-Object -First 1
        $sha = [System.Security.Cryptography.SHA256]::Create()
        $fs = [System.IO.File]::OpenRead("$tmp\$asset")
        try {
            $got = ($sha.ComputeHash($fs) | ForEach-Object { $_.ToString('x2') }) -join ''
        } finally {
            $fs.Dispose()
            $sha.Dispose()
        }
        if (-not $line -or ($line -split '\s+')[0] -ne $got) {
            throw "Checksum mismatch for $asset. Nothing was installed."
        }

        # Avoid Expand-Archive: on Windows PowerShell 5.1 with PowerShell 7 also installed,
        # PSModulePath can load PS 7's Microsoft.PowerShell.Archive which crashes on .NET 4.8.
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::ExtractToDirectory("$tmp\$asset", "$tmp\out")
        New-Item -ItemType Directory -Force $dir | Out-Null
        try {
            # The icon next to the clock came later than skein.exe. The DLL is only in some builds.
            foreach ($file in 'skein.exe', 'skein-tray.exe', 'WebView2Loader.dll') {
                if (Test-Path "$tmp\out\$file") { Copy-Item -Force "$tmp\out\$file" "$dir\$file" }
            }
        } catch {
            throw "Could not replace $dir\$file. If Skein is running, quit it (right-click its icon next to the clock, or run 'skein runner off') and try again."
        }
    } finally {
        Remove-Item -Recurse -Force $tmp
    }

    # Read and write the raw value: the usual API would expand %VARIABLES% in the user's PATH for good.
    $key = Get-Item 'HKCU:\Environment'
    $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    if (($path -split ';') -notcontains $dir) {
        $new = (@($path.TrimEnd(';'), $dir) | Where-Object { $_ }) -join ';'
        Set-ItemProperty 'HKCU:\Environment' Path $new -Type ExpandString
        # Setting any variable this way tells open programs that the environment changed.
        [Environment]::SetEnvironmentVariable('SKEIN_PATH_REFRESH', $null, 'User')
        Write-Host "Added $dir to your PATH (other already-open terminals need a restart)."
    }
    if (($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }

    Write-Host "Installed $(& "$dir\skein.exe" --version) to $dir\skein.exe"
    if (Test-Path "$dir\skein-tray.exe") {
        Write-Host 'Show Skein next to the clock: skein tray (on Windows 11, new icons may sit behind the ^ arrow)'
    }
    if (-not (Get-Command nats-server -ErrorAction SilentlyContinue)) {
        Write-Host 'Optional: install nats-server for instant delivery. Without it, Skein uses HTTP.'
    }
    Write-Host 'Start your own Hub: skein up'
    if ((& "$dir\skein.exe" --help | Out-String) -match '(?m)^\s+setup\b') {
        Write-Host 'Or connect to one: skein setup'
    } else {
        Write-Host 'Or connect to one: skein login <address> <code>   (the Hub shows this line in Settings, Computers)'
        Write-Host 'Then connect your AI tools: skein install'
    }
}
