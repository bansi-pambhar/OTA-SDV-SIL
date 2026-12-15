set -e
sudo ip link add name br0 type bridge 2>/dev/null || true
sudo ip addr flush dev br0
sudo ip addr add 192.168.50.1/24 dev br0
sudo ip link set br0 up
sudo ip tuntap del dev tap0 mode tap 2>/dev/null || true
sudo ip tuntap add dev tap0 mode tap user $USER
sudo ip link set tap0 master br0
sudo ip link set tap0 up
echo "[OK] Bridge br0 (192.168.50.1/24) and tap0 are UP."
