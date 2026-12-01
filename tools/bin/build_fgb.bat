@echo off
REM One-click FlatGeobuf Builder for Windows
set SCRIPT_DIR=%~dp0
python "%SCRIPT_DIR%run_builder.py" %*
exit /b %errorlevel%
