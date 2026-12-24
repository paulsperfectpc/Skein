$ErrorActionPreference = 'Stop'
$package = @{
    packageName    = 'skein'
    url64bit       = 'https://github.com/paulsperfectpc/Skein/releases/download/v2.1.0/skein-windows-x64.zip'
    checksum64     = '0000000000000000000000000000000000000000000000000000000000000000'
    checksumType64 = 'sha256'
    unzipLocation  = Split-Path -Parent $MyInvocation.MyCommand.Definition
}
Install-ChocolateyZipPackage @package
