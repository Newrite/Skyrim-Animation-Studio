param(
    [Parameter(Mandatory)] [string] $Instance,
    [Parameter(Mandatory)] [string] $Profile,
    [Parameter(Mandatory)] [string] $Plugin,
    [Parameter(Mandatory)] [string] $Cell,
    [Parameter(Mandatory)] [string] $OutputFile,
    [string] $CollisionTool = "$PSScriptRoot\..\..\CollisionTool"
)
$ErrorActionPreference = 'Stop'
$previous = $env:COLLISION_TOOL_DIR
$collisionRoot = (Resolve-Path -LiteralPath $CollisionTool).Path
$Instance = (Resolve-Path -LiteralPath $Instance).Path
$OutputFile = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
Push-Location "$PSScriptRoot/.."
try {
    $env:COLLISION_TOOL_DIR = $collisionRoot
    cargo run --locked -p studio-cell-import --features collision-tool -- $Instance $Profile $Plugin $Cell $OutputFile
    $code = $LASTEXITCODE
} finally {
    $env:COLLISION_TOOL_DIR = $previous
    Pop-Location
}
exit $code
