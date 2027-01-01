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
        $dirFull = [IO.Path]::GetFullPath($dir).TrimEnd('\')
        $dirPrefix = "$dirFull\"

        # Inspect tray icons running from THIS install folder before swapping files so we only restart
        # icons that were actually running here (preserving --home, never touching another install dir).
        $runningTrays = @()
        try {
            $dirProcs = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object {
                $_.ExecutablePath -and $_.ExecutablePath.StartsWith($dirPrefix, [StringComparison]::OrdinalIgnoreCase)
            })
            foreach ($p in $dirProcs) {
                $leaf = [IO.Path]::GetFileName($p.ExecutablePath)
                if ($leaf -match '^skein-tray\.exe(\.old.*)?$') {
                    $cmd = [string]$p.CommandLine
                    if ($cmd -match '(?:^|\s)--worker(?:\s|$)') { continue }
                    $homeArg = $null
                    if ($cmd -match '(?:^|\s)--home(?:=|\s+)(?:"([^"]+)"|(\S+))') {
                        $homeArg = if ($Matches[1]) { $Matches[1] } else { $Matches[2] }
                    }
                    $runningTrays += @{ Pid = [int]$p.ProcessId; HomeArg = $homeArg }
                }
            }
        } catch {
            # WMI/CIM unavailable; fall back to .old lock detection below without touching any PID.
        }

        foreach ($file in $files) {
            Get-ChildItem -LiteralPath $dir -Filter "$file.old*" -ErrorAction SilentlyContinue |
                ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
        }

        $staged = @()
        $swapped = @()
        try {
            # Stage all files onto the target volume first so a failed copy never leaves a partial update.
            foreach ($file in $files) {
                $src = Join-Path "$tmp\out" $file
                if (-not (Test-Path -LiteralPath $src)) { continue }
                $dst = Join-Path $dir $file
                $new = "$dst.new"
                Copy-Item -LiteralPath $src -Destination $new -Force
                $staged += @{ New = $new; Dst = $dst }
            }

            # Replace existing files atomically with File::Replace (ReplaceFileW) so there is never a
            # moment where skein.exe is missing. Windows allows replacing a running .exe/.dll this way,
            # moving the running image to the .old backup path in one kernel operation.
            foreach ($item in $staged) {
                if (Test-Path -LiteralPath $item.Dst) {
                    $old = "$($item.Dst).old"
                    if (Test-Path -LiteralPath $old) {
                        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
                    }
                    if (Test-Path -LiteralPath $old) {
                        $old = "$($item.Dst).old.$([guid]::NewGuid().ToString('N').Substring(0,6))"
                    }
                    [System.IO.File]::Replace($item.New, $item.Dst, $old, $true)
                    $swapped += @{ Dst = $item.Dst; Old = $old; Existed = $true }
                } else {
                    Move-Item -LiteralPath $item.New -Destination $item.Dst -Force
                    $swapped += @{ Dst = $item.Dst; Old = $null; Existed = $false }
                }
            }
        } catch {
            $err = $_
            $rollbackErrors = @()
            for ($i = $swapped.Count - 1; $i -ge 0; $i--) {
                $m = $swapped[$i]
                try {
                    if ($m.Existed) {
                        if (-not (Test-Path -LiteralPath $m.Old)) {
                            throw "backup $($m.Old) is missing"
                        }
                        if (Test-Path -LiteralPath $m.Dst) {
                            try {
                                [System.IO.File]::Replace($m.Old, $m.Dst, [NullString]::Value, $true)
                            } catch {
                                # A still-running .exe/.dll in .old cannot be opened for write by ReplaceFileW,
                                # but Windows still allows renaming it back once the new target is moved aside.
                                $failedTmp = "$($m.Dst).failed.$([guid]::NewGuid().ToString('N').Substring(0,6))"
                                Move-Item -LiteralPath $m.Dst -Destination $failedTmp -Force -ErrorAction Stop
                                try {
                                    Move-Item -LiteralPath $m.Old -Destination $m.Dst -Force -ErrorAction Stop
                                } catch {
                                    $restoreErr = $_
                                    try { Move-Item -LiteralPath $failedTmp -Destination $m.Dst -Force -ErrorAction Stop } catch {}
                                    throw $restoreErr
                                }
                                Remove-Item -LiteralPath $failedTmp -Force -ErrorAction SilentlyContinue
                            }
                        } else {
                            Move-Item -LiteralPath $m.Old -Destination $m.Dst -Force -ErrorAction Stop
                        }
                    } elseif (Test-Path -LiteralPath $m.Dst) {
                        Remove-Item -LiteralPath $m.Dst -Force -ErrorAction Stop
                    }
                } catch {
                    $rollbackErrors += "$($m.Dst): $($_.Exception.Message)"
                }
            }
            foreach ($file in $files) {
                Remove-Item -LiteralPath (Join-Path $dir "$file.new") -Force -ErrorAction SilentlyContinue
            }
            if ($rollbackErrors.Count -gt 0) {
                throw "Could not update Skein in $dir ($($err.Exception.Message)). Rollback also failed ($($rollbackErrors -join '; ')); check $dir for .old backup files."
            }
            throw "Could not update Skein in $dir ($($err.Exception.Message)). Your previous files were left in place."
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

    # A worker that is on reads the program once, when it starts. The new program starts it again, unless an agent is
    # working right now. A version from before 3.0.2 does not know the command.
    $skeinHome = if ($env:SKEIN_HOME) {
        $env:SKEIN_HOME -replace '^~(?=[\\/]|$)', $env:USERPROFILE
    } else {
        Join-Path $env:USERPROFILE '.skein'
    }
    $workerNotePrinted = $false
    $trayRestarted = $false
    # Native commands with 2>&1 would throw NativeCommandError under $ErrorActionPreference='Stop' in PS 5.1.
    $prevEap = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $restarted = (& "$dir\skein.exe" runner restart 2>&1 | ForEach-Object { $_.ToString().Trim() }) -join ' '
        $restartRc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($restartRc -eq 0) {
        if ($restarted) {
            Write-Host $restarted
        }
    } elseif (Test-Path -LiteralPath (Join-Path $skeinHome 'runner-task.xml')) {
        $workerNotePrinted = $true
        Write-Host "Skein Connect still runs the version from before: $restarted"
        Write-Host 'Restart it when your agents are done: skein runner off; skein runner on'
    }

    if ($runningTrays.Count -gt 0 -and (Test-Path -LiteralPath "$dir\skein-tray.exe")) {
        $trayHomeArgs = @()
        foreach ($t in $runningTrays) {
            try {
                Stop-Process -Id $t.Pid -Force -ErrorAction SilentlyContinue
                Wait-Process -Id $t.Pid -Timeout 3 -ErrorAction SilentlyContinue
            } catch {}
            $keyHome = if ($t.HomeArg) { $t.HomeArg } else { '' }
            if ($trayHomeArgs -notcontains $keyHome) { $trayHomeArgs += $keyHome }
        }
        Start-Sleep -Milliseconds 150
        foreach ($h in $trayHomeArgs) {
            try {
                if ($h) {
                    Start-Process -FilePath "$dir\skein-tray.exe" -ArgumentList @('--home', "`"$h`"")
                } else {
                    Start-Process -FilePath "$dir\skein-tray.exe"
                }
                $trayRestarted = $true
            } catch {
                Write-Host "Could not restart the Skein tray icon ($($_.Exception.Message)). Reopen it with: skein tray"
            }
        }
        if ($trayRestarted) {
            Write-Host 'Restarted the Skein tray icon.'
        }
    }

    # Clean up .old backups now that restarted processes have released their file handles.
    $stillRunning = $false
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        $pendingOld = $false
        foreach ($m in $swapped) {
            if ($m.Old -and (Test-Path -LiteralPath $m.Old)) {
                try {
                    Remove-Item -LiteralPath $m.Old -Force -ErrorAction Stop
                } catch {
                    $pendingOld = $true
                }
            }
        }
        if (-not $pendingOld) { break }
        Start-Sleep -Milliseconds 200
    }
    foreach ($file in $files) {
        Get-ChildItem -LiteralPath $dir -Filter "$file.old*" -ErrorAction SilentlyContinue |
            ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
        if (Get-ChildItem -LiteralPath $dir -Filter "$file.old*" -ErrorAction SilentlyContinue) {
            $stillRunning = $true
        }
    }

    if (-not $workerNotePrinted -and $stillRunning) {
        Write-Host 'Another Skein process is still running the version from before. Start Skein Connect again, also where it runs in a terminal (Ctrl+C), to use the new version.'
    }
    if ((Test-Path "$dir\skein-tray.exe") -and -not $trayRestarted) {
        Write-Host 'Show Skein next to the clock: skein tray (on Windows 11, new icons may sit behind the ^ arrow)'
    }
    if (-not (Get-Command nats-server -ErrorAction SilentlyContinue)) {
        Write-Host 'Optional: install nats-server for instant delivery. Without it, Skein uses HTTP.'
    }
    Write-Host 'Start your own Skein Server: skein up'
    if ((& "$dir\skein.exe" --help | Out-String) -match '(?m)^\s+setup\b') {
        Write-Host 'Or connect to one: skein setup'
    } else {
        Write-Host 'Or connect to one: skein login <address> <code>   (your Skein shows this line in Settings, Computers)'
        Write-Host 'Then connect your AI tools: skein install'
    }
}
