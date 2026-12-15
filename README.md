# Secure Automotive OTA Update — Software-in-the-Loop (SIL) with Rust, Eclipse Leda, Ankaios & containerd

An end-to-end, hardware-ready **Software-in-the-Loop (SIL)** simulation of a secure Over-The-Air (OTA) vehicle update pipeline.  
The in-vehicle **`master-agent`** and **`ecu-agent`** are implemented in **Rust** (compiled as static `musl` binaries), running inside an **Eclipse Leda** QEMU virtual vehicle alongside **Eclipse Ankaios** and isolated per-ECU **`containerd`** runtimes.

---

## Architecture

~~~text
+-------------------------------------------------------------------+
|                        UBUNTU HOST MACHINE                        |
|                                                                   |
|  +-----------------------------+   +---------------------------+  |
|  |   mTLS OTA Cloud Server     |   |  TLS Container Registry   |  |
|  |   (192.168.50.1:8443)       |   |  (192.168.50.1:5000)      |  |
|  +--------------+--------------+   +-------------+-------------+  |
|                 | HTTPS (mTLS)                   | HTTPS (TLS)    |
|  ===============|================================|==============  |
|                 |  Linux Bridge br0 + tap0 (192.168.50.0/24)      |
|  +--------------v--------------------------------v-------------+  |
|  |           QEMU VIRTUAL MACHINE (Eclipse Leda)               |  |
|  |           External Gateway IP: 192.168.50.10                |  |
|  |           Internal Vehicle Switch vbr0: 10.10.0.1/24        |  |
|  |                                                             |  |
|  |   +-------------------+         +-----------------------+   |  |
|  |   | Rust Master Agent +--------->  Eclipse Ankaios      |   |  |
|  |   | (mTLS, ECDSA P256,|   ank   | Server (ank-server)   |   |  |
|  |   |  Anti-Rollback)   |  apply  +-----------------------+   |  |
|  |   +---+-----------+---+                                     |  |
|  |       |           | HTTP over Internal Ethernet (10.10.0.x) |  |
|  |  +----v----+ +----v----+                                    |  |
|  |  |ecu1-ns  | |ecu2-ns  |  (Air-gapped Linux net namespaces) |  |
|  |  |10.10.0.11 |10.10.0.12                                    |  |
|  |  |Rust ECU | |Rust ECU |                                    |  |
|  |  |Agent    | |Agent    |                                    |  |
|  |  |   |     | |   |     |                                    |  |
|  |  |containerd |containerd                                    |  |
|  |  |  #1     | |  #2     |                                    |  |
|  |  |[ecu1 v2]| |[ecu2 v1]|                                    |  |
|  |  +---------+ +---------+                                    |  |
|  +-------------------------------------------------------------+  |
+-------------------------------------------------------------------+
~~~

---

## Key Security & Automotive Features
* **Mutual TLS (mTLS):** Vehicle (`VIN-SIL-VEHICLE-001`) authenticates to the Cloud Server using `rustls` + ECDSA client certificates.
* **Cryptographic Manifest Verification (Pure Rust `p256`):** Every OTA campaign is signed with an OEM ECDSA P-256 key and verified before staging.
* **Anti-Rollback & Anti-Replay Protection:** Rejects expired manifests, VIN mismatches, and version downgrades (`new_version <= installed_version`).
* **Immutable Image Pinning:** All deployments pin exact `@sha256` OCI digests—never mutable tags.
* **Air-Gapped Virtual ECUs:** `ecu1-ns` and `ecu2-ns` are isolated on an internal `10.10.0.0/24` bridge (`vbr0`) with separate `containerd` sockets.
* **Automated Fault-Injection Rollback:** If a newly deployed container crashes or fails `/health` stabilization checks, Ankaios state and `containerd` automatically revert to the locally cached previous version and report `ROLLED_BACK` to the cloud.

---

## Repository Structure
* `rust-agents/master-agent/` — Rust Master Agent (`ureq`, `rustls`, `p256`, `chrono`, `ank` CLI, `ctr`)
* `rust-agents/ecu-agent/` — Rust ECU Agent (`tiny_http`, `ureq`, `ctr` atomic container swap + health monitor)
* `cloud-server/` — mTLS OTA Cloud Server & OEM signed campaign generator (`create_campaign.py`)
* `apps/` — Sample ECU container workloads (`ecu1-v1`, `ecu1-v2`, `ecu1-v3` fault-injection crash test, `ecu2-v1`)
* `vehicle-configs/` — Eclipse Leda systemd units, `containerd` per-ECU configs, and internal `netns` setup
* `pki/` — `generate_pki.sh` script to generate OEM CA, TLS, mTLS, and ECDSA signing keys
* `setup-host-net.sh` — Host Linux bridge (`br0`) + TAP (`tap0`) setup script

---

## Quick Start

### 1. Generate PKI & Start Host Services (Ubuntu Host)
~~~bash
./setup-host-net.sh
./pki/generate_pki.sh
sudo mkdir -p /etc/docker/certs.d/192.168.50.1:5000
sudo cp pki/ca.crt /etc/docker/certs.d/192.168.50.1:5000/ca.crt
~~~
Start the TLS container registry (`registry:2` on port `5000`) and run `python3 cloud-server/ota_cloud_server.py` (port `8443`).

### 2. Build Static Rust Vehicle Agents
~~~bash
rustup target add x86_64-unknown-linux-musl
cd rust-agents/ecu-agent && cargo build --release --target x86_64-unknown-linux-musl
cd ../master-agent && cargo build --release --target x86_64-unknown-linux-musl
~~~
*(For ARM64 hardware targets such as Raspberry Pi / NXP / Jetson, compile with `--target aarch64-unknown-linux-musl`.)*

### 3. Verified Test Scenarios
1. **Tampered Manifest Attack:** Modifying signed manifest bytes -> Rejected (`Signature verification FAILED`).
2. **Rollback Attack:** Sending validly signed `v1` while on `v1`/`v2` -> Rejected (`Anti-rollback check FAILED`).
3. **Valid `v2` Rollout:** Signed `v2` deployed to `ecu1` via Ankaios + `containerd-ecu1` (`ecu2` stays untouched on `v1`) -> `SUCCESS`.
4. **Fault-Injection Rollback (`v3` crash):** Crashing `v3` image detected by `ecu1-agent` -> automatically reverts Ankaios & `containerd-ecu1` to cached `v2` -> `ROLLED_BACK`.
cat << 'EOF' > README.md
# Secure Automotive OTA Update — Software-in-the-Loop (SIL) with Rust, Eclipse Leda, Ankaios & containerd

An end-to-end, hardware-ready **Software-in-the-Loop (SIL)** simulation of a secure Over-The-Air (OTA) vehicle update pipeline.  
The in-vehicle **`master-agent`** and **`ecu-agent`** are implemented in **Rust** (compiled as static `musl` binaries), running inside an **Eclipse Leda** QEMU virtual vehicle alongside **Eclipse Ankaios** and isolated per-ECU **`containerd`** runtimes.

---

## Architecture

~~~text
+-------------------------------------------------------------------+
|                        UBUNTU HOST MACHINE                        |
|                                                                   |
|  +-----------------------------+   +---------------------------+  |
|  |   mTLS OTA Cloud Server     |   |  TLS Container Registry   |  |
|  |   (192.168.50.1:8443)       |   |  (192.168.50.1:5000)      |  |
|  +--------------+--------------+   +-------------+-------------+  |
|                 | HTTPS (mTLS)                   | HTTPS (TLS)    |
|  ===============|================================|==============  |
|                 |  Linux Bridge br0 + tap0 (192.168.50.0/24)      |
|  +--------------v--------------------------------v-------------+  |
|  |           QEMU VIRTUAL MACHINE (Eclipse Leda)               |  |
|  |           External Gateway IP: 192.168.50.10                |  |
|  |           Internal Vehicle Switch vbr0: 10.10.0.1/24        |  |
|  |                                                             |  |
|  |   +-------------------+         +-----------------------+   |  |
|  |   | Rust Master Agent +--------->  Eclipse Ankaios      |   |  |
|  |   | (mTLS, ECDSA P256,|   ank   | Server (ank-server)   |   |  |
|  |   |  Anti-Rollback)   |  apply  +-----------------------+   |  |
|  |   +---+-----------+---+                                     |  |
|  |       |           | HTTP over Internal Ethernet (10.10.0.x) |  |
|  |  +----v----+ +----v----+                                    |  |
|  |  |ecu1-ns  | |ecu2-ns  |  (Air-gapped Linux net namespaces) |  |
|  |  |10.10.0.11 |10.10.0.12                                    |  |
|  |  |Rust ECU | |Rust ECU |                                    |  |
|  |  |Agent    | |Agent    |                                    |  |
|  |  |   |     | |   |     |                                    |  |
|  |  |containerd |containerd                                    |  |
|  |  |  #1     | |  #2     |                                    |  |
|  |  |[ecu1 v2]| |[ecu2 v1]|                                    |  |
|  |  +---------+ +---------+                                    |  |
|  +-------------------------------------------------------------+  |
+-------------------------------------------------------------------+
~~~

---

## Key Security & Automotive Features
* **Mutual TLS (mTLS):** Vehicle (`VIN-SIL-VEHICLE-001`) authenticates to the Cloud Server using `rustls` + ECDSA client certificates.
* **Cryptographic Manifest Verification (Pure Rust `p256`):** Every OTA campaign is signed with an OEM ECDSA P-256 key and verified before staging.
* **Anti-Rollback & Anti-Replay Protection:** Rejects expired manifests, VIN mismatches, and version downgrades (`new_version <= installed_version`).
* **Immutable Image Pinning:** All deployments pin exact `@sha256` OCI digests—never mutable tags.
* **Air-Gapped Virtual ECUs:** `ecu1-ns` and `ecu2-ns` are isolated on an internal `10.10.0.0/24` bridge (`vbr0`) with separate `containerd` sockets.
* **Automated Fault-Injection Rollback:** If a newly deployed container crashes or fails `/health` stabilization checks, Ankaios state and `containerd` automatically revert to the locally cached previous version and report `ROLLED_BACK` to the cloud.

---

## Repository Structure
* `rust-agents/master-agent/` — Rust Master Agent (`ureq`, `rustls`, `p256`, `chrono`, `ank` CLI, `ctr`)
* `rust-agents/ecu-agent/` — Rust ECU Agent (`tiny_http`, `ureq`, `ctr` atomic container swap + health monitor)
* `cloud-server/` — mTLS OTA Cloud Server & OEM signed campaign generator (`create_campaign.py`)
* `apps/` — Sample ECU container workloads (`ecu1-v1`, `ecu1-v2`, `ecu1-v3` fault-injection crash test, `ecu2-v1`)
* `vehicle-configs/` — Eclipse Leda systemd units, `containerd` per-ECU configs, and internal `netns` setup
* `pki/` — `generate_pki.sh` script to generate OEM CA, TLS, mTLS, and ECDSA signing keys
* `setup-host-net.sh` — Host Linux bridge (`br0`) + TAP (`tap0`) setup script

---

## Quick Start

### 1. Generate PKI & Start Host Services (Ubuntu Host)
~~~bash
./setup-host-net.sh
./pki/generate_pki.sh
sudo mkdir -p /etc/docker/certs.d/192.168.50.1:5000
sudo cp pki/ca.crt /etc/docker/certs.d/192.168.50.1:5000/ca.crt
~~~
Start the TLS container registry (`registry:2` on port `5000`) and run `python3 cloud-server/ota_cloud_server.py` (port `8443`).

### 2. Build Static Rust Vehicle Agents
~~~bash
rustup target add x86_64-unknown-linux-musl
cd rust-agents/ecu-agent && cargo build --release --target x86_64-unknown-linux-musl
cd ../master-agent && cargo build --release --target x86_64-unknown-linux-musl
~~~
*(For ARM64 hardware targets such as Raspberry Pi / NXP / Jetson, compile with `--target aarch64-unknown-linux-musl`.)*

### 3. Verified Test Scenarios
1. **Tampered Manifest Attack:** Modifying signed manifest bytes -> Rejected (`Signature verification FAILED`).
2. **Rollback Attack:** Sending validly signed `v1` while on `v1`/`v2` -> Rejected (`Anti-rollback check FAILED`).
3. **Valid `v2` Rollout:** Signed `v2` deployed to `ecu1` via Ankaios + `containerd-ecu1` (`ecu2` stays untouched on `v1`) -> `SUCCESS`.
4. **Fault-Injection Rollback (`v3` crash):** Crashing `v3` image detected by `ecu1-agent` -> automatically reverts Ankaios & `containerd-ecu1` to cached `v2` -> `ROLLED_BACK`.

