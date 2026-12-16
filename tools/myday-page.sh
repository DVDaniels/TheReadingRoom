#!/bin/sh
# Makes src/myday.html, the page My Day by The Reading Room opens: index.html marked data-app="myday".
# Run before building with tauri.myday.conf.json. The file is made fresh each time, so it never drifts from index.html.
set -e
cd "$(dirname "$0")/../src"
sed -e 's|<html lang="en">|<html lang="en" data-app="myday">|' -e 's|<title>The Reading Room</title>|<title>My Day</title>|' index.html > myday.html
grep -q 'data-app="myday"' myday.html
