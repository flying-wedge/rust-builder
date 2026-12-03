# Contributing

## Prerequisites

- Rust 1.99.1 (installed automatically by `rustup` from `rust-toolchain.toml`)
- Node.js 22+ for the browser tests and frontend checks
- `just` for the convenience recipes

## Local checks

```bash
npm ci
just check           # fast: fmt, clippy, and Rust tests
just verify          # fmt, clippy, Rust tests, docs, lint, typecheck
just coverage        # line-coverage gate
just e2e             # Playwright (desktop, iPhone 17, Pixel 10 Pro XL, WebKit) + axe
just e2e-mobile      # iPhone 17 and Pixel 10 Pro XL projects only
just security        # cargo-deny and shellcheck
just pipeline-lint   # actionlint and hadolint
```

`just ci` mirrors the CI gates.

## API changes

1. Update the `utoipa` annotations in `src/`.
2. Regenerate the snapshot and TypeScript types:

   ```bash
   just openapi
   ```

3. Add or update integration tests in `tests/api.rs`, including a 401 case when the operation is
   protected.
4. Add a migration if the schema changes; never edit an applied migration.

## Database changes

Migrations are forward-only and embedded at compile time. Add a new
`migrations/NNNN_description.sql` file. Include a test for the new column or
constraint, and verify that existing rows survive an upgrade. Readiness compares
the applied version with the embedded one, so no constant needs updating.

Keep list sorts index-backed: add a partial index for `deleted_at IS NULL` (or
`IS NOT NULL` for the trash) and extend the query-plan regression test in
`tests/db.rs` when adding a sortable column.

## Frontend changes

- Keep the no-build ES-module structure.
- Do not inject untrusted text with `innerHTML`; use `textContent` or the
  `element()` helper in `static/js/render.js`.
- Add a Vitest test for behavior that is not pure formatting.
- Run `npm run lint` and `npm run typecheck`.

## Pull requests

- Keep the change focused.
- Include tests for bug fixes.
- Do not commit `.env`, databases, backups, or `target/`.
