#!/bin/sh
# Frame library launch. Empty Steam launch options. The client lists PCs.
# A Steam install keeps the client beside this script; a sideload keeps it in $HOME.
DIR=/opt/steamvr/bin/linuxarm64
export LD_LIBRARY_PATH="$DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
CLIENT="$(dirname "$0")/framedesktop-client"
[ -x "$CLIENT" ] || CLIENT="${HOME:-/home/steamos}/framedesktop-client"
exec "$CLIENT"
