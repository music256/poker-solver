@echo off
setlocal
cd /d "%~dp0"
if "%~1"=="" (
 set "INPUT=%~dp0custom.json"
) else (
 set "INPUT=%~f1"
)
if not exist "%INPUT%" (
 echo Copy river.json to custom.json and edit it, or drag a request JSON onto this script.
 pause
 exit /b 1
)
personal-solver.exe --cli "%INPUT%" > CUSTOM_REPORT.json 2> CUSTOM_ERROR.txt
set "RC=%ERRORLEVEL%"
start "" notepad.exe CUSTOM_REPORT.json
echo Exit code: %RC%
pause
exit /b %RC%
