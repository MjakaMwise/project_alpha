#!/bin/sh
# Puts a copy made by scripts/backup.sh back, also on a new server:
#   scripts/restore.sh backups/2026-01-31-031500.tar.gz
# The data from before stays in the folder before-restore of the volume until the next restore.
set -eu
file="$(realpath "${1:?Which backup? For example: scripts/restore.sh backups/2026-01-31-031500.tar.gz}")"
cd "$(dirname "$0")/.."
gzip -t "$file"
docker compose stop shop
# Whatever happens, the shop starts again.
trap 'docker compose up -d shop' EXIT
if docker compose run --rm -T --no-deps shop sh -c '
  set -e
  umask 077
  cd /data
  rm -rf restore
  trap "rm -rf /data/restore" EXIT
  mkdir restore
  tar -C restore -xz
  test -s restore/customize.db -o -d restore/uploads
  rm -rf before-restore
  mkdir before-restore
  for item in customize.db customize.db-journal customize.db-wal customize.db-shm uploads; do
    if [ -e "$item" ]; then mv "$item" before-restore/; fi
  done
  mv restore/* .' < "$file"
then
  echo "Restored $file"
else
  echo "Nothing was changed: $file is not a backup of the shop." >&2
  exit 1
fi
