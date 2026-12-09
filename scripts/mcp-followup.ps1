param(
    [Parameter(Mandatory)]
    [string]$CredentialFile
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$start = [Diagnostics.ProcessStartInfo]::new((Join-Path $root 'target/release/uke.exe'))
$start.UseShellExecute = $false
$start.WorkingDirectory = $root
$start.ArgumentList.Add('mcp')

$secure = (Get-Content -LiteralPath $CredentialFile -Raw).Trim() | ConvertTo-SecureString
try {
    $start.Environment['OPENROUTER_API_KEY'] = [Net.NetworkCredential]::new('', $secure).Password
    $server = [Diagnostics.Process]::Start($start)
} finally {
    $null = $start.Environment.Remove('OPENROUTER_API_KEY')
    $secure.Dispose()
}
$server.WaitForExit()
exit $server.ExitCode
