import base64
import ipaddress
import json
from datetime import datetime, timezone
from pathlib import Path
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

root = Path(__file__).resolve().parents[1]
out = root / 'crates/fp-windows/tests/fixtures/native'
out.mkdir(parents=True, exist_ok=True)
ca_key = ec.derive_private_key(int.from_bytes(bytes([11]) * 32, 'big'), ec.SECP256R1())
leaf_key = ec.derive_private_key(int.from_bytes(bytes([7]) * 32, 'big'), ec.SECP256R1())
name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, 'FairPlay native test authority')])
start = datetime(2025, 1, 1, tzinfo=timezone.utc)
end = datetime(2040, 1, 1, tzinfo=timezone.utc)
ca = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(ca_key.public_key())
      .serial_number(99).not_valid_before(start).not_valid_after(end)
      .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
      .add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), critical=True)
      .add_extension(x509.SubjectKeyIdentifier.from_public_key(ca_key.public_key()), critical=False)
      .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(ca_key.public_key()), critical=False)
      .sign(ca_key, hashes.SHA256()))
encode = lambda cert: cert.public_bytes(serialization.Encoding.DER)
(out / 'ca.der').write_bytes(encode(ca))
(out / 'ca.pem').write_bytes(ca.public_bytes(serialization.Encoding.PEM))
(out / 'key.pem').write_bytes(leaf_key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
profile = json.loads((root / 'config/native-browser-profile.json').read_text())
profile['authority'] = base64.b64encode(encode(ca)).decode()
(out / 'profile.json').write_text(json.dumps(profile))
spki = leaf_key.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)
(out / 'placeholder-spki.der').write_bytes(spki)
for label, eku, address, before, after in [
    ('client', ExtendedKeyUsageOID.CLIENT_AUTH, None, start, end),
    ('server', ExtendedKeyUsageOID.SERVER_AUTH, '10.200.31.64', start, end),
    ('cn-only', ExtendedKeyUsageOID.SERVER_AUTH, None, start, end),
    ('wrong-host', ExtendedKeyUsageOID.SERVER_AUTH, '10.200.31.65', start, end),
    ('expired', ExtendedKeyUsageOID.CLIENT_AUTH, None, datetime(2020, 1, 1, tzinfo=timezone.utc), datetime(2021, 1, 1, tzinfo=timezone.utc)),
]:
    builder = (x509.CertificateBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, '10.200.31.64' if label == 'cn-only' else 'FairPlay native device')]))
               .issuer_name(name).public_key(leaf_key.public_key()).serial_number(1).not_valid_before(before).not_valid_after(after)
               .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
               .add_extension(x509.ExtendedKeyUsage([eku]), critical=True)
               .add_extension(x509.KeyUsage(True, False, False, False, False, False, False, False, False), critical=True))
    builder = builder.add_extension(x509.SubjectKeyIdentifier.from_public_key(leaf_key.public_key()), critical=False).add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(ca_key.public_key()), critical=False)
    if address:
        builder = builder.add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address(address))]), critical=False)
    cert = builder.sign(ca_key, hashes.SHA256())
    (out / f'{label}.der').write_bytes(encode(cert))
    (out / f'{label}.pem').write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    if label == 'client':
        (out / 'client.pfx').write_bytes(pkcs12.serialize_key_and_certificates(b'FairPlay public native fixture', leaf_key, cert, [ca], serialization.BestAvailableEncryption(b'fairplay-public-test')))
        (out / 'client-tbs.der').write_bytes(cert.tbs_certificate_bytes)
csr = x509.CertificateSigningRequestBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, 'FairPlay native device')])).sign(leaf_key, hashes.SHA256())
(root / 'crates/fp-core/tests/fixtures/native-csr-info.der').write_bytes(csr.tbs_certrequest_bytes)
print('Wrote isolated public fixtures; test authority scalar is fixed in test code only.')
