<#
.SYNOPSIS
  Start llama-server for a model profile in anvil.toml.

.EXAMPLE
  .\scripts\start-llama-server.ps1                       # the default profile; Ctrl+C stops it
  .\scripts\start-llama-server.ps1 -Profile gpt-oss-20b  # a named profile
  .\scripts\start-llama-server.ps1 -DryRun               # only print the command
#>
[CmdletBinding()]
param(
    [string]$Config,
    # -Profile also works. Not named $Profile: that is PowerShell's own variable.
    [Alias('Profile')][string]$ProfileName,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
# Set the default here, not in param(): Windows PowerShell 5.1 leaves $PSScriptRoot
# empty inside param() when the script is started with `powershell -File`.
if (-not $Config) { $Config = Join-Path $PSScriptRoot '..\anvil.toml' }
. (Join-Path $PSScriptRoot 'anvil-config.ps1')

$cfg = Read-AnvilConfig -Path $Config
$s = $cfg['server']
if (-not $s) { throw "anvil.toml has no [server] section" }
$p = Get-AnvilProfile -Config $cfg -Name $ProfileName
if ($p.backend -ne 'llama-server') {
    throw "profile '$($p.name)' uses backend '$($p.backend)', not llama-server; start that server instead."
}

# Fail early, with a message that says which setting is wrong.
if (-not (Test-Path -LiteralPath $s.binary)) { throw "[server].binary points to a missing file: $($s.binary)" }
if (-not $p.model_path) { throw "[profiles.$($p.name)] needs model_path" }
foreach ($key in 'model_path', 'chat_template_file', 'mtp_file') {
    if ($p[$key] -and -not (Test-Path -LiteralPath $p[$key])) {
        throw "[profiles.$($p.name)].$key points to a file that does not exist: $($p[$key])"
    }
}
# A quantized V cache only works with flash attention.
if ($p.cache_type_v -and ($p.cache_type_v -notin @('f16', 'f32', 'bf16')) -and -not $s.flash_attn) {
    throw "[profiles.$($p.name)].cache_type_v = '$($p.cache_type_v)' needs [server] flash_attn = true."
}

$argList = @(
    '--model', $p.model_path,
    '--host', $s.host,
    '--port', $s.port,
    '--parallel', $s.parallel,
    '--flash-attn', $(if ($s.flash_attn) { 'on' } else { 'off' }),
    # --jinja: format prompts with the model's real Jinja chat template
    # (needed for tool calls, reasoning and JSON schema to work properly).
    '--jinja'
)
if ($p.gpu_layers) { $argList += '--n-gpu-layers', $p.gpu_layers }
if ($p.ctx_size) { $argList += '--ctx-size', $p.ctx_size }
if ($p.cache_type_k) { $argList += '--cache-type-k', $p.cache_type_k }
if ($p.cache_type_v) { $argList += '--cache-type-v', $p.cache_type_v }
if ($p.chat_template_file) { $argList += '--chat-template-file', $p.chat_template_file }
if ($p.experts_in_file) { $argList += '--cpu-moe', '--no-repack' }
if ($p.mtp_tokens) {
    $argList += '--spec-type', 'draft-mtp', '--spec-draft-n-max', $p.mtp_tokens
    if ($p.mtp_file) { $argList += '--model-draft', $p.mtp_file }
}
# Reuse matching pieces of the last prompt (256 tokens or more), as the app does.
if (-not ($s.extra_args -match '(^|\s)--cache-reuse(\s|=|$)')) { $argList += '--cache-reuse', 256 }
if ($s.extra_args) { $argList += ($s.extra_args -split '\s+' | Where-Object { $_ }) }

# Show the exact command, so you can learn the flags and copy it if needed.
$shown = ($argList | ForEach-Object { if ("$_" -match '\s') { "`"$_`"" } else { "$_" } }) -join ' '
Write-Host "profile: $($p.name)" -ForegroundColor Cyan
Write-Host "$($s.binary) $shown" -ForegroundColor Cyan
if ($DryRun) { return }

# Is something already listening on our port?
$busy = Get-NetTCPConnection -LocalPort $s.port -State Listen -ErrorAction SilentlyContinue
if ($busy) {
    $owner = (Get-Process -Id $busy[0].OwningProcess -ErrorAction SilentlyContinue).ProcessName
    throw "Port $($s.port) is already in use by '$owner'. Stop it first, or change [server].port."
}

Write-Host "Starting llama-server on http://$($s.host):$($s.port)  (Ctrl+C to stop)" -ForegroundColor Green
& $s.binary @argList
exit $LASTEXITCODE
