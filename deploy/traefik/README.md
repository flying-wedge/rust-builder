# Traefik reverse proxy

The `proxy` profile in `compose.yaml` runs Traefik in front of the application
and provides:

- ACME/Let's Encrypt TLS termination with an HTTP-to-HTTPS redirect;
- HTTP basic auth (bcrypt) for every request;
- a per-client rate limit;
- HSTS and other security headers;
- a readiness healthcheck against `/api/v1/health/ready`.

The application itself stays on loopback or the private Compose network. Traefik
uses the file provider and does **not** mount the Docker socket.

## Configure

1. Point a DNS `A`/`AAAA` record at the host and allow inbound TCP 80 and 443.
2. Edit `deploy/traefik/dynamic.yml` and replace `customer-hub.example.com`.
3. Create credentials:

   ```bash
   htpasswd -nB admin > deploy/traefik/users   # prompts; avoids shell history
   chmod 600 deploy/traefik/users
   ```

   For production, keep the file outside the repository and Docker build
   context, for example `/etc/customer-hub/traefik-users`, and set
   `TRAEFIK_USERS_FILE` when starting Compose.

4. Set the ACME contact address and start the profile:

   ```bash
   ACME_EMAIL=you@example.com docker compose --profile proxy up --build -d
   ```

5. Keep `ALLOWED_HOSTS` in `compose.yaml` in sync with the public hostname. A
   proxy forwards the original `Host`, so add the DNS name there:

   ```yaml
   ALLOWED_HOSTS: "customer-hub.example.com,localhost,127.0.0.1,customer-hub"
   ```

   Keep `customer-hub` for Traefik's backend healthcheck (`Host:
   customer-hub:3000`) and `127.0.0.1` for the image healthcheck.

6. Verify:

   ```bash
   curl -fsSI https://customer-hub.example.com/ | grep -i strict-transport
   curl -fsS https://customer-hub.example.com/api/v1/health/ready
   curl -fsS -u admin:'your-password' https://customer-hub.example.com/
   ```

## Notes

- The users file is mounted read-only. Do not commit a real one; `users` is
  ignored by `.gitignore` in most deployments. The checked-in `users.example`
  contains an invalid placeholder and will not authenticate.
- The TLS state is stored in the `traefik-letsencrypt` volume. Back it up or be
  prepared to re-issue certificates.
- Rate limiting is per Traefik instance. For multi-instance deployments, enforce
  limits at the edge as well.
- If you terminate TLS elsewhere, remove the `proxy` profile and point the
  existing proxy at `127.0.0.1:3000`.
