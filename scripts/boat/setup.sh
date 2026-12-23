#!/bin/bash
# Boat only: Rust and PostgreSQL 18 for box-test.sh.
set -exo pipefail
sudo apt-get update -q
sudo apt-get install -yq build-essential pkg-config curl ca-certificates python3 zstd postgresql-common
sudo /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y
echo 'create_main_cluster = false' | sudo tee /etc/postgresql-common/createcluster.conf
sudo apt-get install -yq postgresql-18
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.98.1
