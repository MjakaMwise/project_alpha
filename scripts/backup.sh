#!/bin/sh
# Copies everything the shop keeps into backups/<time>.tar.gz while it is running, and removes
# copies older than 30 days. Every night with cron:
#   15 3 * * * /srv/customize/scripts/backup.sh
# Copy the folder "backups" to another machine from time to time: it holds customer data.
set -eu
cd "$(dirname "$0")/.."
umask 077
mkdir -p backups
file="backups/$(date +%Y-%m-%d-%H%M%S).tar.gz"
trap 'rm -f "$file.part"' EXIT
docker compose exec -T shop sh -c '
  set -e
  umask 077
  rm -rf /tmp/copy
  customize backup /tmp/copy >&2
  tar -C /tmp/copy -cz .
  rm -rf /tmp/copy' > "$file.part"
gzip -t "$file.part"
mv "$file.part" "$file"
find backups -name '*.tar.gz' -mtime +30 -delete
echo "Saved $file"
