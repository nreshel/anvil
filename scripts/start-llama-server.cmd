@echo off
rem Double-clickable wrapper: runs start-llama-server.ps1 even if your
rem PowerShell execution policy blocks scripts (it only bypasses it for this one run).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0start-llama-server.ps1" %*
