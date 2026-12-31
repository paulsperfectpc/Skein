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
    if ($url -notlike 'https://*') { throw 'SKEIN_DOWNLOAD_URL must start with https://' }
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

        # The icon next to the clock came later than skein.exe. The DLL is only in some builds.
        $files = 'skein.exe', 'skein-tray.exe', 'WebView2Loader.dll'
        $updatedRunning = $false
        foreach ($file in $files) {
            Get-ChildItem -LiteralPath $dir -Filter "$file.old*" -ErrorAction SilentlyContinue |
                ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
            if (Get-ChildItem -LiteralPath $dir -Filter "$file.old*" -ErrorAction SilentlyContinue) {
                $updatedRunning = $true
            }
        }

        $staged = @()
        $moved = @()
        try {
            # Stage all files onto the target volume first so a failed copy never leaves a missing binary.
            foreach ($file in $files) {
                $src = Join-Path "$tmp\out" $file
                if (-not (Test-Path -LiteralPath $src)) { continue }
                $dst = Join-Path $dir $file
                $new = "$dst.new"
                Copy-Item -LiteralPath $src -Destination $new -Force
                $staged += @{ New = $new; Dst = $dst }
            }

            # Windows lets you rename a running .exe/.dll even when overwriting it is blocked.
            # Move existing files to .old first, swap the staged files in, and roll everything back on error.
            foreach ($item in $staged) {
                if (Test-Path -LiteralPath $item.Dst) {
                    $old = "$($item.Dst).old"
                    if (Test-Path -LiteralPath $old) {
                        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
                    }
                    if (Test-Path -LiteralPath $old) {
                        $old = "$($item.Dst).old.$([guid]::NewGuid().ToString('N').Substring(0,6))"
                    }
                    Move-Item -LiteralPath $item.Dst -Destination $old -Force
                    $moved += @{ Dst = $item.Dst; Old = $old }
                }
                Move-Item -LiteralPath $item.New -Destination $item.Dst -Force
            }
        } catch {
            $err = $_
            for ($i = $moved.Count - 1; $i -ge 0; $i--) {
                $m = $moved[$i]
                if (Test-Path -LiteralPath $m.Old) {
                    Remove-Item -LiteralPath $m.Dst -Force -ErrorAction SilentlyContinue
                    Move-Item -LiteralPath $m.Old -Destination $m.Dst -Force -ErrorAction SilentlyContinue
                }
            }
            foreach ($file in $files) {
                Remove-Item -LiteralPath (Join-Path $dir "$file.new") -Force -ErrorAction SilentlyContinue
            }
            throw "Could not update Skein in $dir ($($err.Exception.Message)). Your previous files were left in place."
        }

        # Delete .old files now when possible; a locked .old means that binary is still running.
        foreach ($m in $moved) {
            try {
                Remove-Item -LiteralPath $m.Old -Force -ErrorAction Stop
            } catch {
                $updatedRunning = $true
            }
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
    if ($updatedRunning) {
        Write-Host 'Restart the worker (skein runner off; skein runner on) and quit and reopen the tray icon to use the new version.'
    }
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
