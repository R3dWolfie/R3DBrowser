#!/bin/bash
# usage: server/deploy.sh host
# Copies the server's source to the host, as ssh knows it, builds it there in Docker and starts it on
# 127.0.0.1:8791. Safe to run again: the data in ~/r3dsync and the settings in ~/.config/r3dsync
# are left alone. It never touches a Cloudflare tunnel: the two files for one are put in place
# if they are missing, and nothing is started. docs/SYNC.md says how to make it public.
set -euo pipefail
host=${1:?usage: server/deploy.sh host}
cd "$(dirname "$0")"

ssh "$host" 'set -e
  mkdir -p ~/r3dsync ~/r3dsync-src ~/.config/r3dsync
  chmod 700 ~/r3dsync ~/.config/r3dsync
  # Empty until the sender is filled in: the server runs, and says that email is not set up.
  [ -e ~/.config/r3dsync/r3dsync.env ] || { umask 077; printf "%s\n" \
    "# R3DSYNC_MAIL_FROM=R3DBrowser <you@example.com>" \
    "# R3DSYNC_SMTP_HOST=smtp.example.com" \
    "# R3DSYNC_SMTP_PORT=465" > ~/.config/r3dsync/r3dsync.env; }'
if command -v rsync > /dev/null && ssh "$host" 'command -v rsync > /dev/null'; then
  rsync -a --delete --exclude target ./ "$host:r3dsync-src/"
else
  # Without rsync on both ends: the same, with tar.
  ssh "$host" 'rm -rf ~/r3dsync-src && mkdir ~/r3dsync-src'
  tar -c --exclude ./target . | ssh "$host" 'tar -x -C ~/r3dsync-src'
fi
ssh "$host" 'set -e
  [ -e ~/.cloudflared/r3dsync.yml ] || [ ! -d ~/.cloudflared ] ||
    sed "s|HOME|$HOME|" ~/r3dsync-src/deploy/cloudflared-r3dsync.yml > ~/.cloudflared/r3dsync.yml
  [ -e ~/.config/systemd/user/cloudflared-r3dsync.service ] || [ ! -d ~/.config/systemd/user ] ||
    cp ~/r3dsync-src/deploy/cloudflared-r3dsync.service ~/.config/systemd/user/cloudflared-r3dsync.service
  cd ~/r3dsync-src
  # Rootless Docker: "root" inside is this user outside, the only one who can write the data.
  if docker info --format "{{.SecurityOptions}}" | grep -q rootless; then echo "R3DSYNC_USER=0:0" > .env; fi
  docker compose up -d --build
  for try in 1 2 3 4 5 6 7 8 9 10; do
    sleep 1
    if curl -fsS http://127.0.0.1:8791/health; then echo; exit 0; fi
  done
  docker compose logs --tail 30
  exit 1'
