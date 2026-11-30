#!/usr/bin/env bash
# Run inside ONLY our disposable oracle fixture after plaintext smoke.
set -euo pipefail
wallet=/tmp/rustable-fixture-wallet
test -f "$wallet/cwallet.sso"
cat > "$ORACLE_HOME/network/admin/listener.ora" <<'CONFIG'
LISTENER=(DESCRIPTION_LIST=(DESCRIPTION=(ADDRESS=(PROTOCOL=IPC)(KEY=EXTPROC_FOR_FREE))(ADDRESS=(PROTOCOL=TCPS)(HOST=)(PORT=1521))))
DEFAULT_SERVICE_LISTENER=FREE
WALLET_LOCATION=(SOURCE=(METHOD=FILE)(METHOD_DATA=(DIRECTORY=/tmp/rustable-fixture-wallet)))
SSL_CLIENT_AUTHENTICATION=FALSE
CONFIG
cat > "$ORACLE_HOME/network/admin/sqlnet.ora" <<'CONFIG'
WALLET_LOCATION=(SOURCE=(METHOD=FILE)(METHOD_DATA=(DIRECTORY=/tmp/rustable-fixture-wallet)))
SSL_CLIENT_AUTHENTICATION=FALSE
CONFIG
lsnrctl stop
lsnrctl start
sqlplus -s / as sysdba <<'SQL'
WHENEVER SQLERROR EXIT SQL.SQLCODE
ALTER SYSTEM SET LOCAL_LISTENER='(ADDRESS=(PROTOCOL=IPC)(KEY=EXTPROC_FOR_FREE))' SCOPE=MEMORY;
ALTER SYSTEM REGISTER;
EXIT;
SQL
