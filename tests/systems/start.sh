#!/bin/sh
# Takes the place of a program for another system, and starts it as `run.sh` says. This stays the same process, so signals
# arrive, and limits hold.
exec $CNS_START "$0.real" "$@"
