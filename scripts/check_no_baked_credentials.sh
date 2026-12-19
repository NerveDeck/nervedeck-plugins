#!/bin/sh
# Fails when a credential is baked into a plugin at build time. NerveDeck ships no client IDs, keys,
# secrets or tokens: plugins take the user's own (see README, "Credentials").
cd "$(dirname "$0")/.." || exit 1
status=0
if grep -rnE 'option_env!\("[A-Z0-9_]*(CLIENT|KEY|SECRET|TOKEN)' --include='*.rs' --exclude-dir=target .; then
  echo "error: credentials must come from the user, not option_env!" >&2
  status=1
fi
for f in $(find . -name build.rs -not -path './target/*'); do
  if grep -nE '\.env\b|dotenv' "$f"; then
    echo "error: $f reads .env; build scripts must not bake in credentials" >&2
    status=1
  fi
done
exit $status
