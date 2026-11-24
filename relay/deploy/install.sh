#!/usr/bin/env bash
# Fanoos Bridge relay installer.
#
#   Behind Cloudflare (e.g. the Netherlands server):  sudo bash install.sh --cloudflare
#   Direct, no CDN (e.g. a server in Iran):            sudo bash install.sh --port 443
#
# Put this script next to the `fanoos-relay` binary and run it as root.
set -euo pipefail

PORT=8443
CLOUDFLARE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --port) PORT="$2"; shift 2 ;;
    --cloudflare) CLOUDFLARE=1; shift ;;
    *) echo "unknown option: $1"; exit 2 ;;
  esac
done

cd "$(dirname "$0")"
[ -f fanoos-relay ] || { echo "fanoos-relay binary not found next to install.sh"; exit 1; }
[ "$(id -u)" = 0 ] || { echo "run as root (sudo)"; exit 1; }

install -m 755 fanoos-relay /usr/local/bin/fanoos-relay
id fanoos-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin fanoos-relay
mkdir -p /var/lib/fanoos-relay
chown fanoos-relay:fanoos-relay /var/lib/fanoos-relay
chmod 700 /var/lib/fanoos-relay

EXTRA=""
[ "$CLOUDFLARE" = 1 ] && EXTRA="--trust-proxy"

cat > /etc/systemd/system/fanoos-relay.service <<UNIT
[Unit]
Description=Fanoos Bridge relay
After=network-online.target
Wants=network-online.target

[Service]
User=fanoos-relay
ExecStart=/usr/local/bin/fanoos-relay --listen 0.0.0.0:${PORT} --data /var/lib/fanoos-relay ${EXTRA}
Restart=always
RestartSec=2
LimitNOFILE=65536
AmbientCapabilities=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/fanoos-relay
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable fanoos-relay >/dev/null
systemctl restart fanoos-relay

if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
  ufw allow "${PORT}/tcp" >/dev/null && echo "firewall: opened port ${PORT}"
fi

sleep 1
if systemctl is-active --quiet fanoos-relay; then
  FP=$(sudo -u fanoos-relay /usr/local/bin/fanoos-relay --fingerprint --data /var/lib/fanoos-relay)
  IP=$(curl -s4 --max-time 5 https://api.ipify.org || hostname -I | awk '{print $1}')
  echo
  echo "=============================================="
  echo " Fanoos relay is running on port ${PORT}"
  echo " Server IP:   ${IP}"
  echo " Fingerprint: ${FP}"
  echo "=============================================="
  echo " Send these two lines back to finish setup."
else
  echo "relay failed to start:"; journalctl -u fanoos-relay -n 20 --no-pager; exit 1
fi
