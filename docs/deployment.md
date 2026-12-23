# Deployment

Run one server per data directory and run each collector beside its own Herdr instance and session logs. Keep the backend reachable only by your proxy or private network. It has no built-in viewer login. The ingest token protects writes.

## Docker run

From the repository root, set and export `BOT_DECK_INGEST_TOKEN` in your shell using a private random value. Then build and run the image.

```sh
docker build -t bot-deck .
docker volume create bot-deck-data
docker run -d --name bot-deck \
  -p 127.0.0.1:8787:8787 \
  -e BOT_DECK_INGEST_TOKEN \
  -v bot-deck-data:/data bot-deck
curl -fsS http://localhost:8787/healthz
```

The image runs as UID and GID 65532. If you use a bind mount instead of a named volume, make the mounted directory writable by that identity. Keep the internal bind and health check on port 8787 unless you change both together. The loopback publication allows a host proxy to connect without exposing the backend to the network.

To try fictional data, use the same image with `serve --demo` as the command. It needs no token or volume.

## Docker Compose

1. Copy `.env.example` to `.env` and fill in the token. Keep the file private.
2. Use `docker compose config --quiet` to check the service definition without printing resolved secrets.
3. Start the stack with `docker compose up --build -d`.
4. Check `docker compose ps`, then request `http://localhost:8787/healthz` from the host.
5. Start collectors on the machines that own the agent sessions. When collectors are remote, set their URLs to the private ingress address instead of localhost.

The included service uses a Compose-managed `daily` volume and publishes only on loopback. A plain `docker compose down` leaves the volume available for the next deployment. Removing volumes with `down -v` erases the daily ledger.

## Dokploy application

1. Create an **Application** and select the Git provider. Enter the public Git repository URL for your bot-deck checkout or fork and choose the branch to deploy.
2. Choose the **Dockerfile** build type. Use the repository root as the build context and `Dockerfile` as the file path. Leave the image command as `serve` for live data.
3. Add `BOT_DECK_INGEST_TOKEN` to the application’s private environment. Leave the image’s default internal bind and `BOT_DECK_DATA_DIR=/data` in place. Optionally configure TTL and budget variables from the README.
4. Add a persistent volume mounted at `/data`. Verify that UID/GID 65532 can write it. Keep the same mount when redeploying.
5. Configure the application’s domain or private ingress to route to **container port 8787**. Use TLS and restrict who can reach the ingress. Viewers and collectors can share the hostname when their routes preserve separate authentication.
6. Use the image’s health check or configure the application health check to run `wget -q -O /dev/null http://localhost:8787/healthz` in the container. Deploy and check that the backend is reachable from the intended network before pointing collectors at it.

The example settings are based on the Dokploy application docs. [Git providers](https://docs.dokploy.com/docs/core/providers) · [Dockerfile build settings](https://docs.dokploy.com/docs/core/applications/build-type) · [Mounts and health checks](https://docs.dokploy.com/docs/core/applications/advanced)

## Reverse proxy

Route the application at the root of its hostname. Forward `POST /api/ingest` with its bearer header intact. If browser routes use Basic Auth, exclude that exact ingest path and method from viewer authentication because Basic and Bearer both use the same header. Keep the backend port private so viewers cannot bypass the proxy. Forward the viewer route `POST /api/look` with its `X-Bot-Deck` header intact. The bot-deck server has no configurable read or idle connection deadlines. Enforce read and idle connection timeouts at the proxy, along with the body-size limit.

### Caddy

Replace the fictional name `deck.example.test` with your deployment domain and configure Caddy to serve a certificate trusted by the collector’s bundled WebPKI roots. For a mesh-only setup without such a certificate, the collector can use HTTP over the encrypted mesh. Keep Basic Auth on an HTTPS viewer endpoint.

```caddyfile
deck.example.test {
    @ingest {
        method POST
        path /api/ingest
    }

    handle @ingest {
        request_body {
            max_size 1048576
        }
        reverse_proxy localhost:8787
    }

    handle {
        basic_auth {
            viewer {env.DECK_VIEWER_PASSWORD_HASH}
        }
        reverse_proxy localhost:8787
    }
}
```

For optional viewer authentication, set the proxy’s `DECK_VIEWER_PASSWORD_HASH` to the output of `caddy hash-password`. Omit the `basic_auth` block when your private network is the viewer access boundary. The application’s ingest token is separate from proxy credentials. [Caddy Basic Auth](https://caddyserver.com/docs/caddyfile/directives/basic_auth) · [Request size limits](https://caddyserver.com/docs/caddyfile/directives/request_body)

### Traefik Docker labels

Add these labels under the bot-deck service. Attach both Traefik and the service to the same Docker network named `deck-proxy`, and remove the app’s host port publication if only Traefik connects to it. The example assumes the Traefik Docker provider and a TLS entry point named `websecure` already exist. Configure certificate delivery in Traefik for your deployment hostname.

```yaml
labels:
  traefik.enable: "true"
  traefik.docker.network: "deck-proxy"
  traefik.http.services.deck.loadbalancer.server.port: "8787"
  traefik.http.services.deck.loadbalancer.healthcheck.path: "/healthz"
  traefik.http.routers.deck-ingest.rule: 'Host(`deck.example.test`) && Path(`/api/ingest`) && Method(`POST`)'
  traefik.http.routers.deck-ingest.priority: "100"
  traefik.http.routers.deck-ingest.entrypoints: "websecure"
  traefik.http.routers.deck-ingest.tls: "true"
  traefik.http.routers.deck-ingest.service: "deck"
  traefik.http.routers.deck-ingest.middlewares: "deck-body"
  traefik.http.middlewares.deck-body.buffering.maxRequestBodyBytes: "1048576"
  traefik.http.routers.deck-view.rule: 'Host(`deck.example.test`)'
  traefik.http.routers.deck-view.priority: "10"
  traefik.http.routers.deck-view.entrypoints: "websecure"
  traefik.http.routers.deck-view.tls: "true"
  traefik.http.routers.deck-view.service: "deck"
  traefik.http.routers.deck-view.middlewares: "deck-view-auth"
  traefik.http.middlewares.deck-view-auth.basicauth.usersfile: "/run/secrets/deck_viewers"
```

The users file must be mounted in the **Traefik** container and contain a generated `user:hash` entry. For a private network without Basic Auth, omit the two viewer-auth label entries. For a Docker Swarm deployment, use the Swarm provider’s service-label conventions. [Traefik Docker routing](https://doc.traefik.io/traefik/reference/routing-configuration/other-providers/docker/) · [Traefik BasicAuth](https://doc.traefik.io/traefik/reference/routing-configuration/http/middlewares/basicauth/)

## Private network only

For same-machine use, keep the loopback bind. For multiple machines, connect them through a private subnet or mesh VPN. Give the deck a private name such as `deck.mesh.example.test` and allow only the intended collector and viewer devices through network policy. Bind the host proxy to the private network interface or use the VPN’s private ingress. Keep the bot-deck backend on loopback or on a Docker network shared only with the proxy. Confirm that an authorized peer can fetch health and that the service is unreachable outside the private network.

## Backup and upgrade

1. Record the deployed revision and the data volume name or bind path. Keep the secret environment in a separate protected backup.
2. Stop the server while taking a consistent backup. Copy the data directory, including `daily.json` for totals and `looks.json` for robot appearances. Live cards and rate observations recover from subsequent collector reports.
3. With Compose, you can copy both files from the current service container into a protected folder. Each file appears after its first successful write.

   ```sh
   mkdir -m 700 -p ./deck-backup
   docker compose stop bot-deck
   docker compose cp bot-deck:/data/daily.json ./deck-backup/daily.json
   docker compose cp bot-deck:/data/looks.json ./deck-backup/looks.json
   ```

4. Build or deploy the new revision with the same data mount and token. With Compose, run `docker compose up --build -d`. Check health, confirm that a collector can report, and compare the displayed UTC totals with the backup.
5. For rollback, stop the new server before restoring the saved data files to the original data volume. Preserve write access for UID/GID 65532 and start the previous revision against that volume.
