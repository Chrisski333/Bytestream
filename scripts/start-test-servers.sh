#!/usr/bin/env bash
# Starts real FTP and SSH servers for the ignored tests in
# crates/bytestream-core/tests/servers.rs.
#
#   sudo apt-get install vsftpd openssh-server openssl python3-pip
#   sudo pip install --break-system-packages pyftpdlib
#   sudo scripts/start-test-servers.sh
#   cargo test -p bytestream-core --test servers -- --ignored
#
# WARNING: creates the system user "bstest" with a publicly known password. Use
# this script only on throw-away machines such as CI runners and containers.
# All servers listen on the loopback interface only.
set -euo pipefail

dir=/tmp/bytestream-test-servers
rm -rf "$dir"
mkdir -p "$dir" /run/sshd /var/run/vsftpd/empty

# --- User ----------------------------------------------------------------------
id bstest >/dev/null 2>&1 || useradd --create-home --shell /bin/bash bstest
echo 'bstest:bytestream-test' | chpasswd

# --- Self-signed certificate, unknown to the operating system -------------------
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj '/CN=Bytestream Test' \
  -keyout "$dir/key.pem" -out "$dir/cert.pem" 2>/dev/null

# --- vsftpd: LIST only, TLS enforced, data connections must resume the session ---
cat > "$dir/vsftpd.conf" <<CONF
listen=YES
listen_address=127.0.0.1
listen_port=2121
background=YES
anonymous_enable=NO
local_enable=YES
write_enable=YES
pasv_min_port=42100
pasv_max_port=42199
secure_chroot_dir=/var/run/vsftpd/empty
pam_service_name=vsftpd
utf8_filesystem=YES
ssl_enable=YES
force_local_data_ssl=YES
force_local_logins_ssl=YES
require_ssl_reuse=YES
rsa_cert_file=$dir/cert.pem
rsa_private_key_file=$dir/key.pem
CONF
chown root "$dir/vsftpd.conf"
vsftpd "$dir/vsftpd.conf"

# --- pyftpdlib: supports MLSD and MFMT, used without encryption --------------------
install -d -o bstest -g bstest "$dir/ftp"
cat > "$dir/ftp_server.py" <<'PYTHON'
import sys
from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
from pyftpdlib.servers import FTPServer

authorizer = DummyAuthorizer()
authorizer.add_user("bstest", "bytestream-test", sys.argv[1], perm="elradfmwMT")
FTPHandler.authorizer = authorizer
FTPServer(("127.0.0.1", 2122), FTPHandler).serve_forever()
PYTHON
# pyftpdlib returns to its start folder after some commands and drops the client
# if it may not enter it. The checkout can be inaccessible for "bstest".
cd "$dir/ftp"
setpriv --reuid=bstest --regid=bstest --clear-groups \
  python3 "$dir/ftp_server.py" "$dir/ftp" >"$dir/ftp_server.log" 2>&1 &

# --- OpenSSH with password and key login ------------------------------------------
ssh-keygen -q -t ed25519 -N '' -f "$dir/host_key"
ssh-keygen -q -t ed25519 -N 'key-passphrase' -f "$dir/user_key"
install -d -m 700 -o bstest -g bstest /home/bstest/.ssh
install -m 600 -o bstest -g bstest "$dir/user_key.pub" /home/bstest/.ssh/authorized_keys
cat > "$dir/sshd_config" <<CONF
ListenAddress 127.0.0.1:2222
HostKey $dir/host_key
PidFile $dir/sshd.pid
PasswordAuthentication yes
UsePAM no
Subsystem sftp internal-sftp
CONF
"$(command -v sshd)" -f "$dir/sshd_config"

# The tests run as an ordinary user and have to read the client key.
chmod 755 "$dir"
chmod 644 "$dir/user_key"

# Wait until all ports accept connections.
for port in 2121 2122 2222; do
  for _ in $(seq 50); do
    (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && continue 2
    sleep 0.1
  done
  echo "Port $port is not reachable." >&2
  exit 1
done
echo "Test servers are running."
