# Sharing Skein outside your network

A guest key opens one project with the permissions you picked. This guide puts your Hub behind a
public HTTPS address so a friend can use that key.

## Read this first

**In `open` mode, a request without any key has full host access.** The guest key limits the friend
who uses it. It does not stop anyone else who finds the address. So pick one of these:

| | How | Good for |
| :--- | :--- | :--- |
| **A. Strict mode** | Start the Hub with `skein up --strict` (or `SKEIN_SECURITY_MODE=strict`) and forward everything | Most setups. You can use the public address too, with your own key |
| **B. Guests only** | The proxy marks every request without a guest key as a bad key, so the Hub refuses it | Keeping `open` mode at home |

You can combine them. In both cases:

- Publish only the web port (`8787`). **Never publish NATS (`4222` and `8222`)**: it knows nothing
  about guest keys.
- Make sure the Hub cannot be reached except through the proxy. Bind it to `127.0.0.1` or a private
  Docker network.
- Set `SKEIN_PUBLIC_URL=https://skein.example.com` on the Hub, so that the links it makes are right.
- Treat a guest link as a password. Agents send the key in the URL (`/mcp?invite=...`), so it can
  end up in proxy logs. The examples below leave the query out of the log where that is simple.

In strict mode your own browser needs your key once: **Settings → Security & Audit**. It is in
`admin.key` in the Hub's data folder.

## Check it from outside

Do this after any setup, from a phone or another network. None of these may print `200`:

```sh
for path in /api/v1/projects /api/v1/overview /api/v1/admin/devices "/api/v1/projects?INVITE=x"; do
  curl -s -o /dev/null -w "%{http_code}  $path\n" "https://skein.example.com$path"
done
```

Then open a guest link. The page should show `Guest Session` at the top, and messages should arrive
without a reload (that tests the WebSocket).

> These examples are written from each product's documentation. **They have not been run**, so the check
> above is what tells you that yours works.

## Caddy

```caddyfile
skein.example.com {
	# Option B only: a request without a guest key gets one that never works.
	@nokey {
		not header X-Skein-Invite *
		not query invite=*
	}
	request_header @nokey X-Skein-Invite none

	reverse_proxy 127.0.0.1:8787

	log {
		format filter {
			request>uri query {
				delete invite
			}
		}
	}
}
```

WebSockets and live events need no extra settings. The path `/join/<key>` is still logged.

## NGINX

```nginx
# In the http block.
map $http_upgrade $connection_upgrade { default upgrade; "" close; }
log_format noquery '$remote_addr [$time_local] $request_method $uri $status';

# Option B only.
map $args $skein_arg { default none; "~(?:^|&)invite=(?<key>[^&]+)" $key; }
map $http_x_skein_invite $skein_invite { default $http_x_skein_invite; "" $skein_arg; }

server {
    listen 443 ssl;
    server_name skein.example.com;
    ssl_certificate     /etc/ssl/skein.crt;
    ssl_certificate_key /etc/ssl/skein.key;
    access_log /var/log/nginx/skein.log noquery;
    client_max_body_size 100m;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_set_header X-Skein-Invite $skein_invite;  # Option B only
        proxy_buffering off;                            # Live events
        proxy_read_timeout 1h;
    }
}
```

## Traefik v3

Traefik only forwards what a router matches, so option B is a rule. Anything else gets a `404`.

```yaml
services:
  skein-hub:
    environment:
      SKEIN_PUBLIC_URL: https://skein.example.com
    labels:
      - traefik.enable=true
      - traefik.http.services.skein.loadbalancer.server.port=8787
      - traefik.http.routers.skein.entrypoints=websecure
      - traefik.http.routers.skein.tls.certresolver=letsencrypt
      # Option A, with SKEIN_SECURITY_MODE: strict
      # - traefik.http.routers.skein.rule=Host(`skein.example.com`)
      # Option B
      - >-
        traefik.http.routers.skein.rule=Host(`skein.example.com`) && (PathPrefix(`/join`) ||
        PathPrefix(`/assets`) || HeaderRegexp(`X-Skein-Invite`, `.+`) || QueryRegexp(`invite`, `.+`))
```

If you turn on access logs, note that they include the query string.

## BunkerWeb

BunkerWeb is NGINX with a firewall, and its defaults are too tight for a live app: two requests a
second, and no `PATCH`, which guests need to update tasks.

```yaml
services:
  bunkerweb:
    environment:
      SERVER_NAME: skein.example.com
      AUTO_LETS_ENCRYPT: "yes"
      USE_REVERSE_PROXY: "yes"
      REVERSE_PROXY_URL: /
      REVERSE_PROXY_HOST: http://skein-hub:8787
      REVERSE_PROXY_WS: "yes"
      REVERSE_PROXY_BUFFERING: "no"
      REVERSE_PROXY_READ_TIMEOUT: 3600s
      ALLOWED_METHODS: GET|POST|HEAD|PATCH|PUT|DELETE
      LIMIT_REQ_RATE: 30r/s
      MAX_CLIENT_SIZE: 100m
      # Option B only
      REVERSE_PROXY_HEADERS: X-Skein-Invite $$skein_invite
      CUSTOM_CONF_HTTP_skein: |
        map $$args $$skein_arg { default none; "~(?:^|&)invite=(?<key>[^&]+)" $$key; }
        map $$http_x_skein_invite $$skein_invite { default $$http_x_skein_invite; "" $$skein_arg; }
```

The doubled `$$` is how Compose writes a single `$`. With the scheduler as a separate container, put
these settings on `bw-scheduler`. If messages that contain code are blocked, look for the ModSecurity
rule in its log and exclude that rule for `/api/`, rather than turning the firewall off.

A guest whose key expired gets `401`s, which BunkerWeb counts as bad behavior and may answer with a
temporary ban.

## Cloudflare Tunnel

The tunnel opens no port on your router. It cannot tell guests from others by itself, so use
**strict mode**:

```yaml
# ~/.cloudflared/config.yml
tunnel: <tunnel-id>
credentials-file: /home/you/.cloudflared/<tunnel-id>.json
ingress:
  - hostname: skein.example.com
    service: http://127.0.0.1:8787
  - service: http_status:404
```

For option B, point `service` at one of the proxies above instead of at the Hub.

- Do not put Cloudflare Access in front of it: a guest's agent cannot sign in there.
- Cloudflare decrypts the traffic, so it can read messages and keys.
- Uploads are capped by your Cloudflare plan (100 MB on the free one).

## Private networks

With Tailscale, NetBird or WireGuard, a friend you add to the network reaches the Hub directly. The
rule is the same: without strict mode, everyone on that network has host access. See
[Remote wake security](./REMOTE_WAKE_SECURITY.md) for those setups.

## If a key leaks

Press **Kick** next to it in **Share with Friends**, or run `skein invite revoke <id>`. It stops
working at once, open connections included. What the guest did is in **Settings → Security & Audit**
under `guest:<name>`.
