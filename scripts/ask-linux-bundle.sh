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
if "$program" may-use --help > /dev/null 2>&1; then
  # (it may run beside the server; what SQLite makes beside the database as root it gives to the database's owner)
  "$program" may-use --data "$data" && exit 0
  echo "this bundle can't be installed here; nothing was changed" >&2
  exit 1
fi
# A program that doesn't know the question knows nothing of held changes either, so only data without them is its
# to use. The name of the key that marks such data lies in the file as it is written.
if grep -aqs held_activated_seq "$data/chorus.db" "$data/chorus.db-wal" "$data/chorus.db.before-rebuild"; then
  echo "This data uses held changes, and the program in this bundle is older than they are. Install a bundle that" \
    "supports held changes ($data); nothing was changed" >&2
  exit 1
fi
echo "the program in this bundle is older than 'may-use'; the data has no held changes, so it can use it"
