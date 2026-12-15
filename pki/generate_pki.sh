#!/bin/bash
set -e
cd "$(dirname "$0")"

openssl ecparam -name prime256v1 -genkey -noout -out ca.key
openssl req -x509 -new -nodes -key ca.key -sha256 -days 3650 \
  -subj "/CN=OEM-Root-CA" -out ca.crt

openssl ecparam -name prime256v1 -genkey -noout -out server.key
openssl req -new -key server.key -subj "/CN=192.168.50.1" -out server.csr
printf "subjectAltName=IP:192.168.50.1\nextendedKeyUsage=serverAuth\n" > server.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
  -out server.crt -days 365 -sha256 -extfile server.ext

openssl ecparam -name prime256v1 -genkey -noout -out vehicle.key
openssl req -new -key vehicle.key -subj "/CN=VIN-SIL-VEHICLE-001" -out vehicle.csr
printf "extendedKeyUsage=clientAuth\n" > vehicle.ext
openssl x509 -req -in vehicle.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
  -out vehicle.crt -days 365 -sha256 -extfile vehicle.ext

openssl ecparam -name prime256v1 -genkey -noout -out ota-sign.priv
openssl ec -in ota-sign.priv -pubout -out ota-sign.pub

chmod 600 *.key *.priv
echo "[OK] PKI certificates and OEM signing keys generated."
