#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
if [ ! -f .godot/global_script_class_cache.cfg ]; then
  sh "$dir/prepare.sh"
fi
GRUESIGHT_GODOT_FPS=60 \
GRUESIGHT_ADAPTER=res://gruesight/adapter.gd \
  exec sh "$dir/run.sh" --path . --script res://gruesight/gruesight.gd
