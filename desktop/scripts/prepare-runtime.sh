#!/usr/bin/env bash
# desktop/scripts/prepare-runtime.sh
# Prepares runtime resources for the PELDRUN launcher on Linux/macOS.
# Run from anywhere; paths are resolved relative to this script.

set -euo pipefail

# Project root is two levels above this script (scripts/ -> desktop/ -> root).
PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BUILD="$PROJECT_ROOT/desktop/build"
ENV_DIR="$BUILD/env"
mkdir -p "$ENV_DIR"

echo "Project root : $PROJECT_ROOT"
echo "Build dir    : $BUILD"

# --- Python (python-build-standalone) ---
if [ ! -d "$ENV_DIR/python" ]; then
  echo "Downloading Python (python-build-standalone)..."
  PY_VERSION="3.12.4"
  PY_URL="https://github.com/indygreg/python-build-standalone/releases/download/20240726/cpython-${PY_VERSION}+20240726-x86_64-unknown-linux-gnu-install_only.tar.gz"
  curl -L "$PY_URL" -o "$ENV_DIR/python.tar.gz"
  mkdir -p "$ENV_DIR/python"
  tar -xzf "$ENV_DIR/python.tar.gz" -C "$ENV_DIR/python" --strip-components=1
  rm "$ENV_DIR/python.tar.gz"
fi

# --- Node.js ---
if [ ! -d "$ENV_DIR/node" ]; then
  echo "Downloading Node.js..."
  NODE_VERSION="22.4.0"
  NODE_URL="https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-x64.tar.xz"
  curl -L "$NODE_URL" -o "$ENV_DIR/node.tar.xz"
  mkdir -p "$ENV_DIR/node"
  tar -xJf "$ENV_DIR/node.tar.xz" -C "$ENV_DIR/node" --strip-components=1
  rm "$ENV_DIR/node.tar.xz"
fi

# --- Frontend standalone ---
FRONTEND_SRC="$PROJECT_ROOT/frontend"
FRONTEND_OUT="$BUILD/frontend-standalone"
if [ ! -d "$FRONTEND_OUT" ]; then
  echo "Building frontend standalone..."
  if [ ! -d "$FRONTEND_SRC" ]; then
    echo "Frontend source not found at $FRONTEND_SRC" >&2
    exit 1
  fi
  cd "$FRONTEND_SRC"
  npm ci
  npm run build
  mkdir -p "$FRONTEND_OUT"
  cp -R .next/standalone/* "$FRONTEND_OUT/"
  [ -d .next/static ] && mkdir -p "$FRONTEND_OUT/.next/static" && cp -R .next/static/* "$FRONTEND_OUT/.next/static/"
  [ -d public ] && cp -R public "$FRONTEND_OUT/public"
fi

echo "Runtime preparation complete."
