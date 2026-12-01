#!/usr/bin/env bash
set -e

echo "==================================================="
echo "  Webtoon & Manga Downloader - Starting Server..."
echo "==================================================="

# Check for virtualenv or python3
if command -v python3 &>/dev/null; then
    PY_CMD="python3"
elif command -v python &>/dev/null; then
    PY_CMD="python"
else
    echo "Error: Python is not installed or not in PATH."
    exit 1
fi

$PY_CMD -m pip install -r requirements.txt
$PY_CMD run.py
