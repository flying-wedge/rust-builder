# API changelog and compatibility policy

Customer Hub serves one versioned contract under `/api/v1`. This page records consumer-visible
changes and the rules for making them.

## Policy

- **Additive changes** may ship within `v1`: new endpoints, new optional request fields, new
  response fields, new headers. Clients must ignore unknown fields and headers.
- **Breaking changes** need either a new major API version (`/api/v2`) or an explicit opt-in
  header agreed with consumers. Examples: removing a field, changing a status code for the same
  input, changing the type or shape of an existing field.
- Every intentional breaking change must appear here with a migration note before release.
- The OpenAPI snapshot (`tests/snapshots/openapi.json`) is the machine-readable contract. A diff
  that adds paths or fields is reviewed; a diff that removes or retypes fields is a breaking change
  and blocks the release until a versioning decision is recorded here.
- Additive response headers are always documented in the OpenAPI document (see the contract
  tests in `tests/contract.rs`).

## 2026-11-02 — current

These changes landed while the project was pre-1.0 and had no external consumers. They are listed
so the next consumer can see the delta.

| Change | Migration |
| --- | --- |
| `GET /customers/{id}/history` returns `{ events, nextBefore }` instead of an array | Read `body.events`; pass `nextBefore` as `before` for the next page |
| Unknown or missing JSON fields return `422 validation_failed` with `details` | Branch on `code === "validation_failed"`; map `details` to form fields |
| `statusCounts` ignore the selected `status` filter | Use them as facets; `total` remains the filtered total |
| A failing `If-Match` returns `412` even when the row is missing | Treat `412` as "refresh then retry"; `404` still means no such resource without a precondition |
| Reusing an `Idempotency-Key` with a different body returns `409 idempotency_conflict` | Generate a new key per logical request; a successful replay carries `Idempotency-Replayed: true` |
| JSON export can be imported; CSV import accepts the export header | Use `POST /customers/import` with `application/json` or `text/csv`; `?dryRun=true` validates |
| `POST /customers/import` returns a `valid` count and `dryRun` flag | Read `valid` for previews; `created` stays zero for a dry run |
| `GET /customers` sends `Link: rel="next"` | Follow the link or keep using `nextCursor` |
| Export sends `X-Total-Count` and `X-Export-Truncated`; duplicates send `X-Result-Truncated` | Detect completeness before treating an export as a full copy |
| New protected `GET /events` keyset feed (`after`, `limit`) | Poll with `after` until `nextAfter` is `null` |
| Named `AUTH_TOKENS` roles (read/write) and per-token audit actors | Use a read token for integrations; write tokens are required for mutations |

Response bodies otherwise keep the same envelope: `{error, code, requestId, details?}`.
