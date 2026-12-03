# Postman collection

Import:

- `CustomerHub.postman_collection.json`
- `CustomerHub.postman_environment.json`

Select the **Customer Hub Local** environment. Start the app with `cargo run` (or `docker compose up`), then run the collection with the Collection Runner **in order**.

The first customer request creates a record and stores:

- `customerId`
- `customerVersion`
- `customerEmail`
- `customerStatus`

Later requests use those variables for the path and the `If-Match` header. The collection covers:

- health, liveness, readiness, version, OpenAPI, metrics, and root `/healthz` / `/readyz`
- create (with `Idempotency-Key`), get, list, search/filter, stats, sort/cursor-ready list
- PUT, PATCH, history, soft delete, trash list, restore
- bulk status/delete/restore
- CSV/JSON export, JSON import, duplicate detection

## Security

The collection uses Postman Bearer auth with the `bearerToken` variable. Leave it empty for the default local no-auth mode. If the server sets `AUTH_TOKEN`, put the same value in the environment; the collection sends `Authorization: Bearer <token>`.

The app accepts `Host: 127.0.0.1` / `localhost` by default and rejects foreign `Origin` headers on mutations. Do not add an `Origin` header. If `ALLOWED_HOSTS` is customized, set `baseUrl` and `rootUrl` to a hostname in that list.
