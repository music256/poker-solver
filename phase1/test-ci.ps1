$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path 'dist/personal-solver.exe').Path
$env:LOCALAPPDATA = Join-Path $env:RUNNER_TEMP "phase1-ci-$env:GITHUB_RUN_ID-$env:GITHUB_RUN_ATTEMPT"
New-Item -ItemType Directory -Force $env:LOCALAPPDATA | Out-Null
$req = Join-Path $env:LOCALAPPDATA 'request.json'
function Invoke-Request($body, [bool]$expectError = $false) {
  $body | ConvertTo-Json -Depth 40 | Set-Content -Encoding utf8NoBOM $req
  $out = & $exe --cli $req
  $rc = $LASTEXITCODE
  $v = ($out -join [Environment]::NewLine) | ConvertFrom-Json
  if ($expectError) {
    if ($rc -eq 0 -or $v.status -ne 'ERROR') { throw "Expected structured error: $out" }
  } elseif ($rc -ne 0 -or $v.status -eq 'ERROR') { throw "CLI failed: $out" }
  return $v
}
function Assert($condition, $message) { if (!$condition) { throw $message } }
function Query($id, $path) { Invoke-Request @{operation='query_solution'; input=@{solution_id=$id; node_path=$path; limit=200}} }
function Test-Node($node) {
  Assert ($node.node_type -eq 'decision') 'Not a decision node'
  Assert ($node.ev_baseline -eq 'decision_point_fold_zero') 'Missing EV baseline'
  $valid = @($node.combos | Where-Object { $_.normalized_weight -gt 0 })
  Assert ($valid.Count -gt 0) 'No weighted combos'
  foreach ($row in $valid) {
    $sum = ($row.action_frequencies | Measure-Object -Sum).Sum
    Assert ([math]::Abs($sum-1) -lt 0.0001) 'Frequency sum'
    Assert ($row.action_ev_bb.Count -eq $node.available_actions.Count) 'EV vector size'
    Assert ($row.equity -ge 0 -and $row.equity -le 1.00001) 'Equity bounds'
  }
}
foreach ($street in @('river','turn')) {
  $body = Get-Content "phase1/$street.json" -Raw | ConvertFrom-Json
  $a = Invoke-Request $body
  Assert ($a.target_reached -eq $true -and !$a.cache_hit) "$street regression target"
  $nodes = if ($street -eq 'river') {33} else {5937}
  Assert ($a.tree_nodes -eq $nodes) "$street tree node regression: $($a.tree_nodes)"
  $b = Invoke-Request $body
  Assert ($b.cache_hit -and $b.solution_id -eq $a.solution_id) "$street cache reuse"
  $q = Query $a.solution_id @()
  Test-Node $q
  $q2 = Query $a.solution_id @()
  Assert (($q | ConvertTo-Json -Depth 40 -Compress) -eq ($q2 | ConvertTo-Json -Depth 40 -Compress)) 'Restart query mismatch'
  if ($street -eq 'turn') {
    $c = Query $a.solution_id @('Check','Check')
    Assert ($c.node_type -eq 'chance' -and $c.possible_cards.Count -gt 0) 'Chance node missing'
    $d = Query $a.solution_id @('Check','Check',('river:'+$c.possible_cards[0]))
    Test-Node $d
    Assert ($d.current_board.Count -eq 5) 'River board missing'
  }
  $a | ConvertTo-Json -Depth 20 | Write-Output
}
$bad = Get-Content phase1/river.json -Raw | ConvertFrom-Json
$bad.input.board[1]=$bad.input.board[0]
$e = Invoke-Request $bad $true
Assert ($e.error -match 'INVALID_INPUT') 'Duplicate board not rejected'
$st = Invoke-Request @{operation='manage_solutions';input=@{action='status'}}
Assert ($st.status -eq 'IDLE') 'Job not idle'
# Launch a deliberately high iteration, very small target job, then request cancellation via separate CLI.
$long = Get-Content phase1/turn.json -Raw | ConvertFrom-Json
$long.input.settings.target_pct_pot=0.000001
$long.input.settings.max_iterations=100000
$long.input.settings.time_limit_s=300
$longPath=Join-Path $env:LOCALAPPDATA 'long.json'
$long | ConvertTo-Json -Depth 40 | Set-Content -Encoding utf8NoBOM $longPath
$p=Start-Process -FilePath $exe -ArgumentList @('--cli', ('"'+$longPath+'"')) -PassThru -RedirectStandardOutput (Join-Path $env:LOCALAPPDATA 'cancel-out.json') -RedirectStandardError (Join-Path $env:LOCALAPPDATA 'cancel-err.txt')
try {
  $st=$null
  for ($i=0;$i -lt 100;$i++) {
    $st=Invoke-Request @{operation='manage_solutions';input=@{action='status'}}
    if ($st.status -eq 'RUNNING') {break}
    if ($p.HasExited) {throw 'Cancellation fixture exited early'}
    Start-Sleep -Milliseconds 50
  }
  Assert ($st.status -eq 'RUNNING') 'No running job observed'
  $cancel=Invoke-Request @{operation='manage_solutions';input=@{action='cancel';job_id=$st.job_id}}
  Assert ($cancel.status -eq 'CANCEL_REQUESTED') 'Cancel request failed'
  if (!$p.WaitForExit(10000)) {throw 'Cancelled process did not exit'}
  $result=Get-Content (Join-Path $env:LOCALAPPDATA 'cancel-out.json') -Raw | ConvertFrom-Json
  Assert ($result.status -eq 'ERROR' -and $result.error -match 'CANCELLED') 'Expected CANCELLED'
} finally {if (!$p.HasExited) {Stop-Process -Id $p.Id -Force}}
$st=Invoke-Request @{operation='manage_solutions';input=@{action='status'}}
Assert ($st.status -eq 'IDLE') 'Job still active'
Write-Output 'Phase 1 regression, restart query and cancellation checks passed'
