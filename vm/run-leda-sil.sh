KVM_FLAG=""
[ -w /dev/kvm ] && KVM_FLAG="-enable-kvm"

qemu-system-x86_64 \
    $KVM_FLAG \
    -netdev tap,id=net0,ifname=tap0,script=no,downscript=no \
    -device virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56 \
    -object rng-random,filename=/dev/urandom,id=rng0 \
    -device virtio-rng-pci,rng=rng0 \
    -drive id=hd,file=leda-sil.qcow2,if=virtio,format=qcow2 \
    -serial mon:stdio \
    -serial null \
    -serial mon:vc \
    -nographic \
    -object can-bus,id=canbus0 \
    -device kvaser_pci,canbus=canbus0 \
    -drive if=pflash,format=qcow2,file=ovmf.qcow2 \
    -cpu IvyBridge \
    -machine q35 \
    -smp 4 \
    -m 4G
