<#
.SYNOPSIS
  Check that a running llama-server behaves the way Anvil needs:
  health, a clean chat reply, tokens/sec, KV-cache reuse and JSON-schema output.
  Start the server first (scripts\start-llama-server.ps1) in another terminal.
#>
[CmdletBinding()]
param(
    [string]$Config,
    # -Profile also works. Not named $Profile: that is PowerShell's own variable.
    [Alias('Profile')][string]$ProfileName
)
$ErrorActionPreference = 'Stop'
# Default set here, not in param(): see the note in start-llama-server.ps1.
if (-not $Config) { $Config = Join-Path $PSScriptRoot '..\anvil.toml' }
. (Join-Path $PSScriptRoot 'anvil-config.ps1')

$cfg = Read-AnvilConfig -Path $Config
$p = Get-AnvilProfile -Config $cfg -Name $ProfileName
if ($p.backend -ne 'llama-server') {
    throw "profile '$($p.name)' uses backend '$($p.backend)'; this script tests llama-server only."
}
$root = "http://$($cfg.server.host):$($cfg.server.port)"
$chatUrl = "$($p.base_url.TrimEnd('/'))/chat/completions"
Write-Host "profile: $($p.name)" -ForegroundColor Cyan
$script:failures = 0

function Write-Check([string]$Name, [bool]$Ok, [string]$Detail) {
    $tag = if ($Ok) { 'PASS' } else { 'FAIL' }
    $color = if ($Ok) { 'Green' } else { 'Red' }
    Write-Host ("[{0}] {1,-34}" -f $tag, $Name) -ForegroundColor $color -NoNewline
    Write-Host " $Detail"
    if (-not $Ok) { $script:failures++ }
}

function Invoke-Chat([hashtable]$Body) {
    # Model and sampling settings come from the profile in anvil.toml, never from this script.
    $Body.model = $p.model
    if ($null -ne $p.temperature) { $Body.temperature = $p.temperature }
    if ($null -ne $p.top_p) { $Body.top_p = $p.top_p }
    if ($p.reasoning_effort) { $Body.chat_template_kwargs = @{ reasoning_effort = $p.reasoning_effort } }
    $json = $Body | ConvertTo-Json -Depth 20
    # Send UTF-8 bytes: Windows PowerShell 5.1 would otherwise mangle non-ASCII text.
    $bytes = [Text.Encoding]::UTF8.GetBytes($json)
    Invoke-RestMethod -Method Post -Uri $chatUrl -ContentType 'application/json' -Body $bytes
}

# 1. Is the server up?
try {
    $health = Invoke-RestMethod -TimeoutSec 5 "$root/health"
    Write-Check 'server health' ($health.status -eq 'ok') "status=$($health.status) at $root"
} catch {
    Write-Check 'server health' $false "no answer at $root. Is llama-server running?"
    exit 1
}
$props = Invoke-RestMethod "$root/props"
Write-Host ("       model: {0}" -f (Split-Path -Leaf $props.model_path))
Write-Host ("       context per slot: {0} tokens" -f $props.default_generation_settings.n_ctx)

# 2. A normal chat reply. gpt-oss "thinks" first; with the right chat template
#    llama-server returns that thinking separately in reasoning_content.
$chat = @{
    messages             = @(
        @{ role = 'system'; content = 'You are a concise Rust expert.' },
        @{ role = 'user'; content = 'Write a Rust function that reverses the order of the words in a sentence. Reply with only a code block.' }
    )
    max_tokens           = 600
    cache_prompt         = $true
}
$r1 = Invoke-Chat $chat
$msg = $r1.choices[0].message
$t1 = $r1.timings
Write-Check 'chat reply' ([bool]$msg.content) ("{0} chars, finish_reason={1}" -f "$($msg.content)".Length, $r1.choices[0].finish_reason)
Write-Check 'reasoning kept out of the answer' ([bool]$msg.reasoning_content) ("{0} chars of reasoning returned separately" -f "$($msg.reasoning_content)".Length)
Write-Host ''
Write-Host $msg.content -ForegroundColor DarkGray
Write-Host ''
Write-Check 'generation speed' ($t1.predicted_per_second -gt 20) ("{0} tokens at {1:N1} tok/s" -f $t1.predicted_n, $t1.predicted_per_second)

# 3. Same prompt again: the server should reuse the KV cache for the prompt
#    instead of processing it again (design rule 8: keep the prompt start identical).
$r2 = Invoke-Chat $chat
$t2 = $r2.timings
if ($null -ne $t2.cache_n) {
    Write-Check 'KV cache reuse' ($t2.cache_n -gt 0) ("{0} prompt tokens reused, {1} processed again" -f $t2.cache_n, $t2.prompt_n)
} else {
    Write-Check 'KV cache reuse' ($t2.prompt_n -lt $t1.prompt_n) ("prompt tokens processed: first {0}, second {1}" -f $t1.prompt_n, $t2.prompt_n)
}

# 4. Constrained output: the reply MUST match this JSON schema (design rule 1).
$schema = @{
    type                 = 'object'
    properties           = @{
        tool = @{ type = 'string'; enum = @('read_file', 'search', 'list_dir', 'edit', 'run_command') }
        path = @{ type = 'string' }
    }
    required             = @('tool', 'path')
    additionalProperties = $false
}
# The schema guarantees the SHAPE of the answer, not that it is a good choice:
# the model only picks well if it knows what each tool does.
$tools = 'Tools: read_file(path) shows the contents of a file. list_dir(path) lists a folder. ' +
         'search(path) finds text in files under path. edit(path) changes a file. run_command(path) runs a program.'
# The grammar alone doesn't tell the model what's expected, so it can stall while
# thinking about the format. Milestone 2 found that showing the schema in the
# prompt fixes most of that (LEARNING.md, Milestone 2), as `anvil act` does.
$tools += "`n`nReply with one JSON object that matches this JSON schema, and nothing else:`n" +
          ($schema | ConvertTo-Json -Depth 10 -Compress)
#
# Rarely, a constrained request still runs out of tokens while thinking, so we try
# several times and report each outcome. For a thorough test: `anvil probe`.
$attempts = 5
$valid = 0; $invalid = 0; $unfinished = 0; $sensible = 0
for ($i = 1; $i -le $attempts; $i++) {
    $r3 = Invoke-Chat @{
        messages        = @(
            @{ role = 'system'; content = $tools },
            @{ role = 'user'; content = 'I want to see what is inside src/main.rs. Which tool do you call?' }
        )
        max_tokens      = 600
        response_format = @{ type = 'json_schema'; json_schema = @{ name = 'tool_call'; schema = $schema } }
    }
    $raw = "$($r3.choices[0].message.content)"
    if ($raw.Trim() -eq '') { $unfinished++; continue }
    try {
        $obj = $raw | ConvertFrom-Json
        if (($schema.properties.tool.enum -contains $obj.tool) -and $obj.path) {
            $valid++
            if ($obj.tool -eq 'read_file') { $sensible++ }
        } else { $invalid++ }
    } catch { $invalid++ }
}
# The guarantee we rely on: an answer, when there is one, always matches the schema.
Write-Check 'JSON-schema output always valid' ($invalid -eq 0 -and $valid -gt 0) ("{0}/{1} valid, {2} invalid" -f $valid, $attempts, $invalid)
Write-Host ("       picked read_file (the sensible tool): {0}/{1}" -f $sensible, $valid)
if ($unfinished) {
    Write-Host ("[WARN] {0,-34} {1}/{2} requests ended with no answer (rare; see anvil probe)" -f 'constrained reply finished', $unfinished, $attempts) -ForegroundColor Yellow
}

Write-Host ''
if ($script:failures) { Write-Host "$($script:failures) check(s) failed." -ForegroundColor Red; exit 1 }
Write-Host 'All checks passed.' -ForegroundColor Green
exit 0
