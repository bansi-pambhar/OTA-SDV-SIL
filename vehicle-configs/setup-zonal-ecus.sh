set -e
mkdir -p /data/ota-vehicle/ecus /etc/containerd

for Z in 1 2 3 4; do
  ip link add name vbr-z${Z} type bridge 2>/dev/null || true
  ip addr flush dev vbr-z${Z}
  ip addr add 10.10.${Z}.1/24 dev vbr-z${Z}
  ip link set vbr-z${Z} up
done

ECUS="
ecu-bms:zone1:1:10.10.1.11
ecu-inverter:zone1:1:10.10.1.12
ecu-braking:zone1:1:10.10.1.13
ecu-camera:zone2:2:10.10.2.11
ecu-radar:zone2:2:10.10.2.12
ecu-planner:zone2:2:10.10.2.13
ecu-hvac:zone3:3:10.10.3.11
ecu-door:zone3:3:10.10.3.12
ecu-lights:zone3:3:10.10.3.13
ecu-ivi:zone4:4:10.10.4.11
"

IDX=0
for ENTRY in $ECUS; do
  IDX=$((IDX + 1))
  OLD_IFS="$IFS"
  IFS=":"
  set -- $ENTRY
  IFS="$OLD_IFS"
  ECU="$1"; ZONE="$2"; ZNUM="$3"; IP="$4"

  NS="${ECU}-ns"
  SOCK="/run/containerd-${ECU}/containerd.sock"
  V_BR="veth-z${ZNUM}-${IDX}a"
  V_ECU="veth-z${ZNUM}-${IDX}b"

  ip netns del "$NS" 2>/dev/null || true
  ip netns add "$NS"
  ip link add "$V_BR" type veth peer name "$V_ECU"
  ip link set "$V_BR" master "vbr-z${ZNUM}"
  ip link set "$V_BR" up
  ip link set "$V_ECU" netns "$NS"
  ip netns exec "$NS" ip link set lo up
  ip netns exec "$NS" ip addr add "${IP}/24" dev "$V_ECU"
  ip netns exec "$NS" ip link set "$V_ECU" up

  mkdir -p "/var/lib/containerd-${ECU}" "/run/containerd-${ECU}"
  cat << TOML > "/etc/containerd/config-${ECU}.toml"
version = 2
root = "/var/lib/containerd-${ECU}"
state = "/run/containerd-${ECU}"
[grpc]
  address = "${SOCK}"
[plugins."io.containerd.grpc.v1.cri".registry]
  config_path = "/etc/containerd/certs.d"
TOML

  cat << ENV > "/data/ota-vehicle/ecus/${ECU}.env"
ECU_NAME=${ECU}
ZONE=${ZONE}
NETNS_NAME=${NS}
NETNS_PATH=/var/run/netns/${NS}
SOCK=${SOCK}
BIND_ADDR=${IP}:9000
ENV

  systemctl restart "containerd-ecu@${ECU}"
done

sleep 2

for ENTRY in $ECUS; do
  OLD_IFS="$IFS"
  IFS=":"
  set -- $ENTRY
  IFS="$OLD_IFS"
  ECU="$1"; ZONE="$2"; ZNUM="$3"; IP="$4"

  SOCK="/run/containerd-${ECU}/containerd.sock"
  ctr --address "$SOCK" image pull --hosts-dir /etc/containerd/certs.d 192.168.50.1:5000/zonal-ecu-app:v1 >/dev/null
  ctr --address "$SOCK" tasks rm -f "${ECU}-app" 2>/dev/null || true
  ctr --address "$SOCK" containers rm "${ECU}-app" 2>/dev/null || true
  ctr --address "$SOCK" run -d \
    --env "ECU_NAME=${ECU}" \
    --env "ZONE=${ZONE}" \
    --with-ns "network:/var/run/netns/${ECU}-ns" \
    192.168.50.1:5000/zonal-ecu-app:v1 "${ECU}-app"
  systemctl restart "ecu-agent@${ECU}"
  echo "[OK] Started ${ZONE} -> ${ECU} (${IP})"
done

echo "[OK] All 10 Zonal ECUs across 4 Zones are running!"
