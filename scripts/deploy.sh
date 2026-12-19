#!/bin/sh
# Build and install tcanvas.exe into %USERPROFILE%\tcanvas, then restart the app.
# The exe embeds the agent and updates ~/.local/bin/tcanvas-agent itself on startup.
# The tmux terminals survive the app restart.
#
#   ./scripts/deploy.sh            # build, install, restart
#   ./scripts/deploy.sh --no-start # without restarting
set -eu
cd "$(dirname "$0")/.."

start=1
[ "${1:-}" = "--no-start" ] && start=0

ps=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe
fail() {
    printf 'deploy: %s\n' "$1" >&2
    exit 1
}

# Where to install, checked before anything is built or stopped: a wrong guess would stop the
# running app and copy the exe nowhere useful.
profile_win=$(cmd.exe /c 'echo %USERPROFILE%' 2>/dev/null </dev/null | tr -d '\r' || true)
case "$profile_win" in
    "" | *%*) fail "cannot read %USERPROFILE% from Windows (cmd.exe gave '$profile_win'); the running app is left alone" ;;
esac
profile=$(wslpath "$profile_win" 2>/dev/null || true)
[ -n "$profile" ] && [ -d "$profile" ] || fail "the Windows profile folder '$profile_win' is not reachable from WSL; the running app is left alone"
exe_win="$profile_win\\tcanvas\\tcanvas.exe"
dest=$profile/tcanvas
# The same paths inside PowerShell's single quotes, where a quote is written twice.
ps_quote() {
    printf '%s' "$1" | sed "s/'/''/g"
}
exe_ps=$(ps_quote "$exe_win")
dir_ps=$(ps_quote "$profile_win\\tcanvas")

# Build first: if it fails, the running app is left untouched.
echo "→ build"
cargo build -q --release --target x86_64-pc-windows-gnu -p tcanvas

# Windows locks a running .exe: stop the running instance first.
"$ps" -NoProfile -Command "Get-Process tcanvas -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Milliseconds 300" </dev/null

mkdir -p "$dest"
cp target/x86_64-pc-windows-gnu/release/tcanvas.exe "$dest/tcanvas.exe"
printf '→ installed: %s\n' "$exe_win"

if [ "$start" = 1 ]; then
    if "$ps" -NoProfile -Command "\$ErrorActionPreference = 'Stop'; Start-Process -FilePath '$exe_ps' -WorkingDirectory '$dir_ps'" </dev/null >/dev/null; then
        echo "→ started"
    else
        fail "could not start $exe_win (installed, not running)"
    fi
fi
