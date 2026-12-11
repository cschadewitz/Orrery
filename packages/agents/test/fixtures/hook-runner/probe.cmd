@echo off
rem A command hook run through `shell: cmd` in the runner's tests (#1935): cmd runs this file as
rem its script, which hands its arguments and stdin to hook.mjs. NODE_BIN comes from the hook's env.
"%NODE_BIN%" "%~dp0hook.mjs" %*
exit /b %ERRORLEVEL%
