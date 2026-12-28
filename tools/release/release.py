#!/usr/bin/env python3
"""Stable release version gate and Ed25519 manifest signing."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]


def version():
    with (ROOT / 'Cargo.toml').open('rb') as stream:
        value = tomllib.load(stream)['package']['version']
    if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', value):
        raise ValueError('Cargo version must be stable X.Y.Z')
    return value


def guard(tag):
    value = version()
    if tag != 'v' + value:
        raise ValueError('tag must match Cargo version exactly')
    with (ROOT / 'Cargo.lock').open('rb') as stream:
        packages = tomllib.load(stream)['package']
    if not any(p['name'] == 'netnut-rotator-rust' and p['version'] == value for p in packages):
        raise ValueError('Cargo.lock version differs')
    print(value)


def sign(asset, platform, arch, key_path, public_hex):
    if (platform, arch) not in {('macos', 'aarch64'), ('windows', 'x86_64')}:
        raise ValueError('unsupported platform')
    output = Path(f'manifest-{platform}-{arch}.json')
    signature = Path(str(output) + '.sig')
    signature.unlink(missing_ok=True)
    output.unlink(missing_ok=True)
    if not re.fullmatch('[0-9a-fA-F]{64}', public_hex):
        raise ValueError('missing or invalid pinned public key')
    public_der = subprocess.check_output(['openssl', 'pkey', '-in', key_path, '-pubout', '-outform', 'DER'])
    # RFC 8410 SubjectPublicKeyInfo for Ed25519, followed by exactly 32 bytes.
    if len(public_der) != 44 or public_der[:12].hex() != '302a300506032b6570032100' or public_der[12:].hex() != public_hex.lower():
        raise ValueError('signing key does not match pinned Ed25519 public key')
    file = Path(asset)
    digest = hashlib.sha256()
    length = 0
    with file.open('rb') as stream:
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
            length += len(chunk)
    if not length:
        raise ValueError('empty installer')
    manifest = {'product': 'netnut-rotator-rust', 'version': version(), 'os': platform,
                'arch': arch, 'asset_name': file.name, 'length': length, 'sha256': digest.hexdigest()}
    payload = (json.dumps(manifest, separators=(',', ':')) + '\n').encode()
    with tempfile.TemporaryDirectory() as tmp:
        unsigned = Path(tmp) / 'manifest'
        signed = Path(tmp) / 'signature'
        unsigned.write_bytes(payload)
        subprocess.run(['openssl', 'pkeyutl', '-sign', '-rawin', '-inkey', key_path,
                        '-in', str(unsigned), '-out', str(signed)], check=True)
        if signed.stat().st_size != 64:
            raise ValueError('invalid Ed25519 signature length')
        subprocess.run(['openssl', 'pkeyutl', '-verify', '-rawin', '-pubin', '-inkey',
                        '/dev/stdin', '-in', str(unsigned), '-sigfile', str(signed)],
                       input=subprocess.check_output(['openssl', 'pkey', '-in', key_path, '-pubout']),
                       check=True, stdout=subprocess.DEVNULL)
        signature.write_bytes(signed.read_bytes())
        output.write_bytes(payload)


if __name__ == '__main__':
    try:
        if len(sys.argv) == 3 and sys.argv[1] == 'guard':
            guard(sys.argv[2])
        elif len(sys.argv) == 5 and sys.argv[1] == 'sign':
            sign(sys.argv[2], sys.argv[3], sys.argv[4], os.environ['NETNUT_SIGNING_KEY_FILE'],
                 os.environ['NETNUT_UPDATE_PUBLIC_KEY_HEX'])
        else:
            raise ValueError('usage: release.py guard vX.Y.Z | sign ASSET OS ARCH')
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        print(f'release refused: {error}', file=sys.stderr)
        sys.exit(1)
