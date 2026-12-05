id
uname -a
cat /etc/os-release | head -3
echo "--- ip ---"
hostname -I
echo "--- disk ---"
df -h / | tail -1
echo "--- py ---"
python3 --version
echo "--- home ---"
ls /home
echo "--- sshd ---"
systemctl is-active ssh 2>/dev/null || systemctl is-active sshd 2>/dev/null
