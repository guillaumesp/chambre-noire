#!/bin/sh
# Tries the application that bundle.sh made, on a Mac with a session open.
#
#   sh packaging/macos/smoke.sh "OUT/Chambre noire.app" LOGS [PHOTO.dng]
#
# Everything goes to LOGS, the library included: nothing of the user is read or written.
set -eu

app=$1
mkdir -p "$2"
logs=$(cd "$2" && pwd)
photo=${3:-}
bin="$app/Contents/MacOS"
data="$logs/data"
export CHAMBRE_NOIRE_DIR="$data-tools"

echo "== programs"
"$bin/chambre-noire-mcp" --version
"$bin/chambre-noire-cli" --gpus | tee "$logs/gpus.txt"
[ -s "$logs/gpus.txt" ] || echo "no graphics card here"
if [ -n "$photo" ]; then
    "$bin/chambre-noire-cli" -f jpg -o "$logs/export" "$photo"
    "$bin/chambre-noire-cli" --engine cpu -f png -o "$logs/export" "$photo"
    ls -l "$logs/export"
fi

echo "== application"
alive() { kill -0 "$pid" 2> /dev/null; }
before=$(find "$app" -type f | sort | xargs -I {} shasum "{}")
set -- --data-dir "$data"
[ -z "$photo" ] || set -- "$@" "$photo"
open -n --stdout "$logs/app.out" --stderr "$logs/app.err" "$app" --args "$@"
sleep 15
pid=$(pgrep -n -x chambre-noire || true)
screencapture -x "$logs/screen.png" || echo "no screenshot"
cat "$logs/app.err" || true
if [ -z "$pid" ] || ! alive; then
    echo "the application is not running any more" >&2
    find "$HOME/Library/Logs/DiagnosticReports" -name 'chambre-noire*' -exec cp {} "$logs/" \; || true
    exit 1
fi
[ -s "$data/catalogue/catalogue.db" ] || { echo "no catalogue was made" >&2; exit 1; }
# The application has asked GitHub which version is published: what came of it.
cat "$data/preferences/mises-a-jour.json" || echo "no answer about the versions"
echo

echo "== Cmd+Q"
# Only told: the keys of another program may be refused here.
osascript -e "tell application \"System Events\"
    set frontmost of (first process whose unix id is $pid) to true
    delay 1
    keystroke \"q\" using command down
end tell" &
keys=$!
n=0
while alive && [ $n -lt 20 ]; do sleep 1; n=$((n + 1)); done
kill $keys 2> /dev/null || true
if alive; then
    echo "WARNING: still there after Cmd+Q, stopped"
    screencapture -x "$logs/after-cmd-q.png" || true
    kill "$pid"
else
    echo "closed after $n s"
fi

# An application never changes its own files.
[ "$before" = "$(find "$app" -type f | sort | xargs -I {} shasum "{}")" ] || { echo "files of the application changed" >&2; exit 1; }
codesign --verify --deep --strict "$app"
echo "== done"
