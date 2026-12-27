#!/bin/bash
# Sets up real SSH servers for the tests in src-tauri/src/e2e.rs, on a Linux machine that is thrown away afterwards
# (GitHub Actions, a container). It makes a user, changes the login of root and lets both in with test keys:
# never run it on a machine that you want to keep.
#
#   sudo tests/sshd.sh /tmp/tackeys
#
# Ports: 2222 an ordinary server, 2223 refuses every change of mode, 2224 cannot copy files (OpenSSH before 9.0).
set -euo pipefail
[ "${TAC_THROWAWAY:-}" = 1 ] || { echo "Set TAC_THROWAWAY=1 if this machine may be thrown away." >&2; exit 1; }
[ "$(id -u)" = 0 ] || { echo "This has to run as root." >&2; exit 1; }
keys=$1

groupadd -f tacsecond
id tacuser >/dev/null 2>&1 || useradd -m -s /bin/bash -G tacsecond tacuser
echo 'tacuser:Tac!test123' | chpasswd
# On GitHub's machines every new folder in /home gets an access control list. The tests make their own lists, and need
# files without one as well.
setfacl -Rb /home/tacuser || [ "${TAC_NO_ACL:-}" = 1 ] # WSL has none

mkdir -p "$keys"
[ -e "$keys/id_plain" ] || ssh-keygen -q -t ed25519 -N '' -C tac-test -f "$keys/id_plain"
[ -e "$keys/id_enc" ] || ssh-keygen -q -t ed25519 -N keypass123 -C tac-test -f "$keys/id_enc"
[ -e "$keys/id_rsa" ] || ssh-keygen -q -t rsa -b 3072 -N '' -C tac-test -f "$keys/id_rsa"
if command -v puttygen >/dev/null; then
  echo keypass123 >"$keys/passphrase"
  puttygen "$keys/id_plain" -O private -o "$keys/id_putty.ppk"
  puttygen "$keys/id_plain" -O private -o "$keys/id_putty_enc.ppk" --new-passphrase "$keys/passphrase"
fi
for home in /home/tacuser /root; do
  mkdir -p "$home/.ssh"
  cat "$keys"/*.pub >>"$home/.ssh/authorized_keys"
  chmod 700 "$home/.ssh"
  chmod 600 "$home/.ssh/authorized_keys"
done
chown -R tacuser: /home/tacuser/.ssh

ssh-keygen -A
mkdir -p /run/sshd
for server in /usr/lib/openssh/sftp-server /usr/lib/ssh/sftp-server /usr/libexec/openssh/sftp-server; do
  [ -x "$server" ] && break
done
start() {
  cat >"/etc/ssh/tac_$1" <<EOF
Port $1
ListenAddress 127.0.0.1
PidFile /run/sshd/tac_$1.pid
UsePAM yes
PasswordAuthentication yes
PermitRootLogin prohibit-password
AcceptEnv LANG LC_*
MaxStartups 100
Subsystem sftp $server $2
EOF
  "$(command -v sshd)" -f "/etc/ssh/tac_$1"
}
start 2222 ""
start 2223 "-P setstat,fsetstat"
start 2224 "-P copy-data"
