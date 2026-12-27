#!/bin/sh
# Makes the folder $1 a disk of 6 MB. Only on a machine that is thrown away.
set -eu
[ "$(id -u)" = 0 ] || exec sudo sh "$0" "$1"
case $1 in /home/tacuser/*) who=tacuser ;; *) who=${SUDO_USER:-root} ;; esac
sudo -u "$who" mkdir -p "$1"
mount -t tmpfs -o "size=6m,mode=755,uid=$(id -u "$who"),gid=$(id -g "$who")" tmpfs "$1"
