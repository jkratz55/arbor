#!/bin/sh
# Only run this interpreter from a test with its private HOME.
# Other tests can briefly inherit a writable descriptor during fork. Reading
# the per-test file as script data avoids exec(2) returning ETXTBSY on Linux.
exec /bin/sh "$HOME/.arbor-fixture-command" "$@"
