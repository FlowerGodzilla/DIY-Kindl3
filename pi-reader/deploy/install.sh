#!/usr/bin/env bash
# Run on the Pi, as your normal user, from the project folder:  bash deploy/install.sh
# This one-time step needs the internet; the reader itself never uses the network.
set -euo pipefail

APP_DIR=/opt/pi-reader
DATA_DIR=/var/lib/pi-reader
LIBRARY_DIR=/boot/firmware/library
RUN_USER="$USER"

sudo apt-get update
sudo apt-get install -y build-essential curl \
  libsdl2-dev libsdl2-ttf-dev fonts-dejavu-core \
  poppler-utils poppler-data fonts-urw-base35 \
  libgles2 libegl1 libgbm1 libgl1-mesa-dri

if ! command -v cargo >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  source "$HOME/.cargo/env"
fi

cargo build --release -j 2

sudo install -d "$APP_DIR" "$DATA_DIR" "$LIBRARY_DIR/Books"
sudo install -m 755 target/release/pi-reader "$APP_DIR/pi-reader"
sudo chown -R "$RUN_USER":"$RUN_USER" "$DATA_DIR"
sudo usermod -aG video,render,input "$RUN_USER"

# Lets the reader's "Power off" button shut the Pi down, and nothing else.
echo "$RUN_USER ALL=(root) NOPASSWD: /usr/bin/systemctl poweroff" | sudo tee /etc/sudoers.d/pi-reader >/dev/null
sudo chmod 440 /etc/sudoers.d/pi-reader
sudo visudo -cf /etc/sudoers.d/pi-reader

sed "s/__USER__/$RUN_USER/" deploy/pi-reader.service | sudo tee /etc/systemd/system/pi-reader.service >/dev/null
sudo systemctl daemon-reload
sudo systemctl enable --now pi-reader.service
echo "Installed. Logs: journalctl -u pi-reader -f"
