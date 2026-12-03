set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# Fast feedback: formatting, lints, and unit tests only.
check: fmt-check clippy test

# Run the local verification gate.
verify: fmt-check clippy machete docs test doc-test lint-frontend typecheck lint-openapi check-postman-openapi docs-links

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all --check

clippy:
    cargo clippy --locked --all-targets --all-features -- -D warnings

machete:
    cargo machete

docs:
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --document-private-items

test:
    cargo test --locked --all-targets

test-release:
    cargo test --locked --release --all-targets

doc-test:
    cargo test --locked --doc

lint-js:
    npm run lint:js

lint-html:
    npm run lint:html

lint-frontend:
    npm run lint

lint-openapi:
    npm run lint:openapi

docs-links:
    npm run lint:docs

check-postman-openapi:
    npm run check:postman-openapi

typecheck:
    npm run typecheck

test-unit-coverage:
    npm run test:unit:coverage:enforce

postman:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"
    port="${PORT:-3201}"
    trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; rm -rf "$tmp"' EXIT
    STATIC_DIR=static HOST=127.0.0.1 PORT="$port" DATABASE_URL="sqlite://$tmp/postman.db" cargo run --locked --quiet &
    pid=$!
    for _ in $(seq 1 60); do
        curl -fsS "http://127.0.0.1:$port/api/v1/health" >/dev/null && break
        sleep 0.5
    done
    npx --yes newman@6.2.3 run \
        postman/CustomerHub.postman_collection.json \
        -e postman/CustomerHub.postman_environment.json \
        --env-var "baseUrl=http://127.0.0.1:$port/api/v1" \
        --env-var "rootUrl=http://127.0.0.1:$port" \
        --reporters cli

audit:
    npm audit --audit-level=high

coverage:
    cargo llvm-cov --locked --all-targets --fail-under-lines 80 --fail-under-regions 80 --fail-under-functions 80

test-unit:
    npm run test:unit

api-types:
    npm run generate:api

docs-ui:
    npm run generate:docs

e2e:
    npm ci --ignore-scripts
    npm run lint
    npm run typecheck
    npm run test:unit
    cargo build --locked
    npx playwright install chromium webkit
    npx playwright test

# Run only the latest iPhone (WebKit) and Pixel (Chromium) projects.
e2e-mobile:
    cargo build --locked
    npm run test:e2e:mobile

security:
    cargo deny check
    shellcheck scripts/*.sh
    typos

pipeline-lint:
    actionlint .github/workflows/*.yml
    hadolint Dockerfile
    docker compose config --quiet

openapi:
    UPDATE_OPENAPI=1 cargo test --test openapi
    npm run generate:api

backup:
    ./scripts/backup.sh

# Back up the database, restore it to a scratch path, and compare row counts.
restore-drill:
    ./scripts/restore-drill.sh

docker:
    docker build -t customer-hub .

# Mirror the CI gates locally.
ci: verify coverage audit security pipeline-lint test-release e2e test-unit-coverage

# Build the image and verify its readiness healthcheck.
docker-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    docker build -t customer-hub:ci .
    trap 'docker rm -f customer-hub-ci >/dev/null 2>&1 || true' EXIT
    docker run --rm -d --name customer-hub-ci -p 127.0.0.1:3199:3000 -v /tmp/customer-hub-ci:/data customer-hub:ci
    for _ in $(seq 1 60); do
        docker inspect customer-hub-ci 2>/dev/null | grep -q '"Status": "healthy"' && break
        sleep 1
    done
    docker inspect customer-hub-ci | grep -q '"Status": "healthy"'
