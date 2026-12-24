@echo off
setlocal DisableDelayedExpansion
set "PY=%~dp0runtime\bin\python.exe"
if not exist "%PY%" for %%I in (python.exe) do set "PY=%%~$PATH:I"
if not defined PY goto missing
if /i "%PY%"=="%LOCALAPPDATA%\Microsoft\WindowsApps\python.exe" goto missing
if "%~1"=="" goto picker
"%PY%" -I -B "%~dp0tools\portable.py" -- "%~1"
goto finish
:picker
"%PY%" -I -B "%~dp0tools\portable.py"
:finish
if not errorlevel 1 exit /b 0
pause
exit /b 1
:missing
echo MPX requires a local Python 3.12+ runtime.
pause
exit /b 1
