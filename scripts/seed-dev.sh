#!/usr/bin/env bash
# Seed a local `vault server -dev` with ~490 deeply nested KV v2 secrets and
# create a restricted token that can only list one subtree (to exercise the
# ACL-based crawl). Usage:
#   vault server -dev -dev-root-token-id=root -dev-listen-address=127.0.0.1:18200 &
#   VAULT_ADDR=http://127.0.0.1:18200 VAULT_TOKEN=root scripts/seed-dev.sh
set -euo pipefail

: "${VAULT_ADDR:?set VAULT_ADDR}"
: "${VAULT_TOKEN:?set VAULT_TOKEN (root token of the dev server)}"

vault secrets enable -path=secrets -version=2 kv >/dev/null 2>&1 || true

envs=(dev qa staging prod support)
apps=(iam payments identity search billing catalog ingest notifications reporting order-service user-profile-api inventory shipping checkout analytics api-gateway auth-gateway customer-activity-reporting-service)
names=(app-secrets database GITHUB_TOKEN api-key webhook oauth tls-cert smtp)
count=0
for env in "${envs[@]}"; do
  for app in "${apps[@]}"; do
    for name in "${names[@]}"; do
      path="secrets/apps/${env}/${app}/${name}"
      vault kv put -mount=secrets "${path#secrets/}" \
        USERNAME="${app}-${env}" PASSWORD="dev-$(openssl rand -hex 8)" \
        NOTE="$(printf 'seeded by vlt\nfor local testing')" >/dev/null &
      count=$((count + 1))
      (( count % 20 == 0 )) && wait
    done
  done
done
wait
vault kv put -mount=secrets shared/ci/github-actions/deploy-key CLIENT_ID=x CLIENT_SECRET=y >/dev/null
echo "seeded $((count + 1)) secrets"

vault policy write vlt-restricted - >/dev/null <<'EOF'
path "secrets/metadata/apps/prod/*" { capabilities = ["list"] }
path "secrets/data/apps/prod/*"     { capabilities = ["read"] }
path "secrets/data/apps/staging/payments/*" { capabilities = ["read"] }
EOF
vault token create -policy=vlt-restricted -ttl=8h -field=token
