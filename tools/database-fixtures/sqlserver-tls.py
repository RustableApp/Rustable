"""Generate disposable fixture-only CA/server keys; never installs host trust."""
import pathlib, subprocess
out = pathlib.Path(__file__).resolve().parents[2] / 'target/connection-expansion/sqlserver-tls'
out.mkdir(parents=True, exist_ok=True)
def openssl(*args):
    subprocess.run(['openssl', *args], cwd=out, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
openssl('req','-x509','-newkey','rsa:2048','-nodes','-days','2','-subj','/CN=Rustable Disposable SQL Server CA','-keyout','ca.key','-out','ca.pem')
openssl('req','-new','-newkey','rsa:2048','-nodes','-subj','/CN=localhost','-keyout','server.key','-out','server.csr')
(out/'server.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n')
openssl('x509','-req','-in','server.csr','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-days','2','-extfile','server.ext','-out','server.pem')
for name in ['ca.key','server.key']:
    (out/name).chmod(0o600)
(out/'mssql.conf').write_text('[network]\ntlscert = /qa/server.pem\ntlskey = /qa/server.key\ntlsprotocols = 1.2\nforceencryption = 1\n')
print(out)
