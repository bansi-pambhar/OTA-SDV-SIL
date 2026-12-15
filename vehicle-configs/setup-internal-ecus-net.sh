set -e
ip link add name vbr0 type bridge 2>/dev/null || true
ip addr flush dev vbr0
ip addr add 10.10.0.1/24 dev vbr0
ip link set vbr0 up

setup_ecu_ns() {
  local NS=$1
  local VETH_HOST=$2
  local VETH_ECU=$3
  local IP=$4

  ip netns del $NS 2>/dev/null || true
  ip netns add $NS
  ip link add $VETH_HOST type veth peer name $VETH_ECU
  ip link set $VETH_HOST master vbr0
  ip link set $VETH_HOST up
  ip link set $VETH_ECU netns $NS

  ip netns exec $NS ip link set lo up
  ip netns exec $NS ip addr add ${IP}/24 dev $VETH_ECU
  ip netns exec $NS ip link set $VETH_ECU up
}

setup_ecu_ns "ecu1-ns" "veth-ecu1-br" "eth-ecu1" "10.10.0.11"
setup_ecu_ns "ecu2-ns" "veth-ecu2-br" "eth-ecu2" "10.10.0.12"

echo "[OK] Internal Automotive Ethernet ready: Master=10.10.0.1, ECU1=10.10.0.11, ECU2=10.10.0.12"
