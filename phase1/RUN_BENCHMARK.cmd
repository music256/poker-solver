@echo off
setlocal
cd /d "%~dp0"
echo Running Phase 1 regression fixtures. Close heavy apps first.
set "REPORT=REPORT_PHASE1.txt"
> "%REPORT%" echo Phase 1 local run %DATE% %TIME%
for %%S in (river turn) do (
 echo Running %%S...
 >> "%REPORT%" echo === %%S ===
 personal-solver.exe --cli %%S.json >> "%REPORT%" 2>&1
 if errorlevel 1 echo %%S reported an error. See report.
)
start "" notepad.exe "%REPORT%"
pause
