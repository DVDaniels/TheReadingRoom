#!/bin/bash
# 1.4.3 store + site shots (Today leads). Mock data: today-init.js; pictures: scenes.py.
set -e
cd "$(dirname "$0")"
export INIT="$(cat today-init.js)"
cafe() { echo 'const go=()=>{const el=document.querySelector(".cf-new"); let n=el.parentElement; while(n && !(n.scrollHeight>n.clientHeight+5 && getComputedStyle(n).overflowY!=="visible")) n=n.parentElement; n=n||document.scrollingElement; n.scrollTop += el.getBoundingClientRect().top - '$1';}; go(); await sleep(1500); go(); await sleep(800);'; }
bash shootall.sh iphone ios 430 932 3 || true
python3 shoot.py iphone-s9 "$(cafe 250)" --platform ios --w 430 --h 932 --scale 3
for d in "ipad ios 1366 1024" "mac macos 1440 900"; do set -- $d
  bash shootall.sh $1 $2 $3 $4 2 || true
  python3 shoot.py $1-s9 "$(cafe 175)" --platform $2 --w $3 --h $4 --scale 2
done
for d in iphone ipad mac; do python3 frame.py $d; done
