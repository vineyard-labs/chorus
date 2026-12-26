#!/usr/bin/env bash
# May the program in an unpacked bundle use the data on this server (D-556, docs/OPS.md section 6)?
#
#   bash ask-linux-bundle.sh <unpacked bundle> <data directory>
#
# scripts/deploy-linux.ps1 sends this file beside the bundle and runs it before the bundle's own install.sh: a bundle
# from before the question existed doesn't ask it. It only reads. Exit code 0: go on.
set -euo pipefail
program="$1/app/chorus-server" data="$2"
[ -d "$data" ] || { echo "there is no $data yet"; exit 0; }
chmod u+x "$program"
# (it may run beside the server; what SQLite makes beside the database as root it gives to the database's owner)
"$program" may-use --data "$data" && exit 0
# Only its own yes counts. A program from before the question can't give one, and a search of the files for the key
# would be a guess: the server writes them meanwhile.
"$program" may-use --help > /dev/null 2>&1 ||
  echo "the program in this bundle is older than 'may-use', so it can't say whether it may use $data" >&2
echo "this bundle can't be installed here; nothing was changed" >&2
exit 1
