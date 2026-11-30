#!/usr/bin/env python3
"""Prepare TLS only on the explicit disposable Oracle fixture; no host trust changes."""
import os
from pathlib import Path
import shlex
import subprocess

if os.environ.get("RUSTABLE_ORACLE_QA") != "1":
    raise SystemExit("Set RUSTABLE_ORACLE_QA=1 after running plaintext Oracle fixture smoke")
root = Path(__file__).resolve().parents[2]
qa = root / "target/oracle-tls-qa"
qa.mkdir(parents=True, exist_ok=True)
wallet = qa / "wallet"
wallet.mkdir(exist_ok=True)
for name in ("cwallet.sso", "cwallet.sso.lck", "ewallet.p12", "ewallet.p12.lck"):
    (wallet / name).unlink(missing_ok=True)
(qa / "trust.p12").unlink(missing_ok=True)

def run(args, **kwargs):
    subprocess.run(args, cwd=root, check=True, **kwargs)

compose = ["docker", "compose", "-f", "tools/database-fixtures/oracle.compose.yml"]
run(["mise", "exec", "--", "mvn", "-q", "-f", "tools/jdbc/pom.xml", "dependency:copy",
     "-Dartifact=com.oracle.database.security:oraclepki:23.26.4.0.0", f"-DoutputDirectory={qa / 'lib'}"])
pki = ["mise", "exec", "--", "java", "-cp", str(qa / "lib/oraclepki-23.26.4.0.0.jar"),
       "oracle.security.pki.textui.OraclePKITextUI", "wallet"]
common = ["-wallet", str(wallet), "-pwd", "RustableFixtureWallet1"]
run(pki + ["create"] + common + ["-auto_login"])
run(pki + ["add"] + common + ["-dn", "CN=localhost", "-keysize", "2048", "-self_signed", "-validity", "7"])
run(pki + ["export"] + common + ["-dn", "CN=localhost", "-cert", str(qa / "cert.pem")])
run(["mise", "exec", "--", "keytool", "-importcert", "-noprompt", "-alias", "fixture-oracle",
     "-file", str(qa / "cert.pem"), "-keystore", str(qa / "trust.p12"), "-storetype", "PKCS12",
     "-storepass", "RustableFixtureTrust1"])
run(compose + ["exec", "-T", "oracle", "mkdir", "-p", "/tmp/rustable-fixture-wallet"])
for name in ("cwallet.sso", "ewallet.p12"):
    # Stream to tmpfs: Docker Desktop copy did not retain files in this tmpfs.
    run(compose + ["exec", "-T", "oracle", "sh", "-c", f"cat > /tmp/rustable-fixture-wallet/{name}"],
        input=(wallet / name).read_bytes())
wrapper = qa / "java-trusted"
wrapper.write_text("#!/bin/sh\nexec " + shlex.quote(str(root / "target/jdbc/runtime/bin/java")) + " " +
                   shlex.quote("-Djavax.net.ssl.trustStore=" + str(qa / "trust.p12")) +
                   ' -Djavax.net.ssl.trustStorePassword=RustableFixtureTrust1 "$@"\n')
wrapper.chmod(0o700)
run(compose + ["exec", "-T", "oracle", "bash"],
    input=(root / "tools/database-fixtures/oracle-enable-tls.sh").read_bytes())
print("Fixture TCPS ready; run RUSTABLE_ORACLE_TLS_QA=1 mise exec -- cargo test --lib db::jdbc::live_tests::native_oracle_tls -- --ignored --nocapture")
