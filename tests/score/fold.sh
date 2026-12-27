#!/bin/sh
# Makes the folder $1 a disk of 20 MB that does not tell upper from lower case (FAT). Only on a machine that is thrown
# away.
set -eu
[ "$(id -u)" = 0 ] || exec sudo sh "$0" "$1"
sudo -u tacuser mkdir -p "$1"
image=$(mktemp)
truncate -s 20M "$image"
mkfs.vfat "$image" >/dev/null
mount -o "loop,uid=$(id -u tacuser),gid=$(id -g tacuser),fmask=0113,dmask=0002" "$image" "$1"
rm "$image"
