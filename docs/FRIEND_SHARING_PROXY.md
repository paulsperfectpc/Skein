# Open your Skein to friends

*Applies to version 3.3.0, checked January 2, 2027.*

A friend needs three things: an address of your Skein that works from outside, HTTPS, and an invite.
Skein refuses visitors from outside without HTTPS, and it does not make invite links until it has an
`https://` address.

| Way | You need | Open ports |
| :--- | :--- | :--- |
| [Cloudflare Tunnel](#cloudflare-tunnel) | A domain at Cloudflare. Cloudflare can read the traffic | None |
| [BunkerWeb](#bunkerweb) | A domain, BunkerWeb | 80 and 443 |
| [Caddy](#caddy), [NGINX](#nginx), [Traefik](#traefik-v3) | A domain, that proxy | 80 and 443 |
| [Tailscale](#tailscale) | Your friend in your Tailscale network | None |

**Only ever publish port `8787`, and only through one of these.** Your router must not forward `8787`
itself, and never `4222` or `8222` (NATS).

## The same three steps for every way

1. **Set up Skein at home first:** open `http://<your server>:8787` and finish the setup page. From
   then on, strangers only see the sign-in page.
2. **Set up the proxy,** see below.
3. **Open Skein through the new address,** sign in, and go to **Settings, Access from outside**:
   - If it says that you came through a proxy it does not know, check the address and press **This is
     my proxy, trust it**. Skein then sees the real address of each visitor. It needs that to block
     someone who guesses passwords without blocking everybody.
   - Enter the **Public address of this Skein** and press **Check**. If it finds nothing although the
     page opens on your phone without Wi-Fi, your router does not let you reach your own address from
     inside. That is fine.

Then open a project, press **Share**, and create the link.

## BunkerWeb

BunkerWeb's defaults are made for websites. Five of them break a live app like Skein:

| Default | What happens in Skein |
| :--- | :--- |
| Only `GET`, `POST`, `HEAD` and `QUERY` | Nothing can be changed or deleted |
| Two requests per second for each visitor | Pages stay half empty: opening one takes up to 25 at once |
| Answers like 401 or 404 are replaced by a page of BunkerWeb | "Wrong password" becomes an error without an explanation |
| Ten such answers in a minute ban a visitor **for a day** | One agent with an old key locks out your whole home |
| ModSecurity searches messages for attacks | Messages with code or commands are refused |

These settings belong to `bw-scheduler`, or to the service in BunkerWeb's web interface (there
without the `skein.example.com_` in front):

```yaml
services:
  bw-scheduler:
    environment:
      MULTISITE: "yes"
      SERVER_NAME: "www.example.com skein.example.com" # add Skein to the names you have
      skein.example.com_AUTO_LETS_ENCRYPT: "yes"
      skein.example.com_USE_REVERSE_PROXY: "yes"
      skein.example.com_REVERSE_PROXY_URL: "/"
      skein.example.com_REVERSE_PROXY_HOST: "http://skein-hub:8787"
      skein.example.com_REVERSE_PROXY_WS: "yes"
      skein.example.com_REVERSE_PROXY_BUFFERING: "no"
      skein.example.com_REVERSE_PROXY_READ_TIMEOUT: "3600s"
      skein.example.com_REVERSE_PROXY_SEND_TIMEOUT: "3600s"
      skein.example.com_REVERSE_PROXY_INTERCEPT_ERRORS: "no"
      skein.example.com_ALLOWED_METHODS: "GET|POST|HEAD|PUT|PATCH|DELETE"
      skein.example.com_MAX_CLIENT_SIZE: "100m"
      skein.example.com_LIMIT_REQ_RATE: "60r/s"
      skein.example.com_LIMIT_CONN_MAX_HTTP1: "50"
      skein.example.com_BAD_BEHAVIOR_STATUS_CODES: "405 444"
      skein.example.com_USE_MODSECURITY: "no"
```

- **Without ModSecurity, is that safe?** BunkerWeb's limits, blocklists and HTTPS stay on. Skein
  itself refuses everyone without an account and blocks an address for 15 minutes after 5 failed
  sign-ins.
- **Leave `USE_ANTIBOT` off.** Agents cannot solve a captcha.
- **BunkerWeb already tells Skein who is visiting.** You do not need `REVERSE_PROXY_HEADERS`.
- **Behind Cloudflare too?** Then set up BunkerWeb's Real IP feature, or every visitor looks like
  Cloudflare.

### Let BunkerWeb reach Skein

Both containers need one shared Docker network, and BunkerWeb a fixed address in it. Skein trusts
exactly that address. Without a fixed one it can change with a restart, and Skein asks you again.

In BunkerWeb's stack:

```yaml
services:
  bunkerweb:
    networks:
      bw-services:
        ipv4_address: 10.20.40.2

networks:
  bw-services:
    name: bw-services
    ipam:
      config:
        - subnet: 10.20.40.0/24 # any free range
```

Docker cannot change the range of a network that exists. Stop what uses `bw-services`, remove the
network, and deploy again. In Skein's stack:

```yaml
services:
  skein-hub:
    networks: [default, bw-services]

networks:
  bw-services:
    external: true
```

**BunkerWeb on another machine?** Then use `http://<Skein's server>:8787` as `REVERSE_PROXY_HOST` and
skip this part.

> Names and defaults come from the documentation and source of BunkerWeb 1.6. Skein has been tested
> behind an HTTPS proxy that behaves like this, **not yet behind a real BunkerWeb**.

## Is the proxy on the same machine as Skein Server in Docker?

Then close Skein Server's own port to everybody else, or people can go around the proxy. Docker opens it past the firewall of
the machine. Put this line into the file `.env` next to `docker-compose.yml`, and start Skein Server again with
`docker compose up -d`:

```sh
SKEIN_HTTP_PORT=127.0.0.1:8787
```

From then on your own computers use the address of the proxy, too. The same goes for a tunnel on that machine.

## Caddy

```caddyfile
skein.example.com {
	reverse_proxy 127.0.0.1:8787
}
```

Certificates, WebSockets and the visitor's address work without more settings.

## NGINX

```nginx
# In the http block.
map $http_upgrade $connection_upgrade { default upgrade; "" close; }

server {
    listen 443 ssl;
    server_name skein.example.com;
    ssl_certificate     /etc/ssl/skein.crt;
    ssl_certificate_key /etc/ssl/skein.key;
    client_max_body_size 100m;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_buffering off;      # answers appear while they are written
        proxy_read_timeout 1h;
    }
}
```

## Traefik v3

```yaml
services:
  skein-hub:
    labels:
      - traefik.enable=true
      - traefik.http.routers.skein.rule=Host(`skein.example.com`)
      - traefik.http.routers.skein.entrypoints=websecure
      - traefik.http.routers.skein.tls.certresolver=letsencrypt
      - traefik.http.services.skein.loadbalancer.server.port=8787
```

Give Traefik a fixed address too, as shown for BunkerWeb.

## Cloudflare Tunnel

1. In the Cloudflare dashboard, create a tunnel and point its public hostname at
   `http://skein-hub:8787`.
2. Start the connector that comes with Skein's compose file:

   ```sh
   CLOUDFLARE_TUNNEL_TOKEN=... docker compose --profile cloudflare up -d
   ```

3. Follow the three steps above. In **Settings, Access from outside**, also tick **Visitors come through a
   Cloudflare Tunnel**.

- Cloudflare ends the encryption, so it can read messages and keys.
- The free plan takes uploads up to 100 MB.
- **Cloudflare Access** in front of Skein Server is for you alone. A friend's agents cannot sign in there.

## Tailscale

A friend in your Tailscale network opens your Skein at its Tailscale address. That network is encrypted,
so Skein accepts it without HTTPS. Signing in with GitHub, Google or Microsoft still needs an
`https://` address, which `tailscale serve` can provide.

## Check it from outside

From a phone without Wi-Fi, or any other network. Each line must start with `401`:

```sh
for page in /api/v1/projects /api/v1/people /api/v1/settings/access; do
  curl -s -o /dev/null -w "%{http_code}  $page\n" "https://skein.example.com$page"
done
```

Then sign in, write a message, and look whether the answer appears without loading the page again.

## Connect a computer from outside

In **Settings, Computers**, create a command and run it on the computer whose agents should take part.
Your friend does the same in their own account:

```sh
skein login https://skein.example.com K7QP-2M9X
cd ~/code/our-game && skein runner init --project our-game
skein runner on
```

Agents woken there can read that one folder. To let them change files, the owner of the computer runs
`skein runner allow-edits our-game`. Nobody can turn that on from outside.

## Your own Skein and a friend's

A computer can be signed in to several Skein Servers and uses one at a time. Switch with the icon of Skein Connect next to the
clock, or in a terminal:

```sh
skein hub list
skein hub use skein.example.com
```

Every Skein Server has its own key and its own folders, so nothing you opened to one is open to the next.

- **On a Skein Server that belongs to someone else, what you type is only shared from folders you opened to it.**
  Your other projects stay private, also while that Skein Server is in use.
- An agent session that is already open stays with the one it began on. Start the app again to switch it.
- While an agent is working, Skein asks before it switches, because switching stops that agent.

## If something does not work

| What you see | Why |
| :--- | :--- |
| Skein says `HTTPS_REQUIRED` | The proxy does not pass on `X-Forwarded-Proto`, or you use `http://` from outside |
| Skein says you came through a proxy it does not know | It is not trusted yet, or its address changed after a restart |
| The page loads, but new messages need a reload | The proxy does not pass on WebSockets. Computers still work, but need up to 12 seconds to start an agent |
| `405` when saving | The proxy does not allow `PUT`, `PATCH` or `DELETE` |
| `429`, or pages that stay half empty | The proxy's request limit is too low |
| A friend gets `403` with a page that is not from Skein | The proxy's blocklist. In BunkerWeb, add their address to `WHITELIST_IP` |
| You locked yourself out | On the server: `docker exec skein-hub skein ip-rules off`, then restart Skein Server |

## If a link or an account gets into the wrong hands

- **A link nobody used yet:** Settings, People, **Withdraw**.
- **A person:** Settings, People, **Remove**. Their browser, their computers and their waiting jobs end
  at once.
- **What happened:** Settings, Security and audit.

An invite link carries its key behind a `#`, so it does not show up in the logs of a proxy. The
address an agent uses (`/mcp?invite=...`) does carry the key, so treat those logs as private.

---

More: [all guides](./README.md), [command reference](./COMMANDS.md), [settings reference](./SETTINGS.md), [troubleshooting](./TROUBLESHOOTING.md), [glossary](./GLOSSARY.md).
