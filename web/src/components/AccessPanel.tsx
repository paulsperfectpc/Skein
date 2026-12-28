import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { ApiError, api } from '../api';
import type { AccessChange, AccessMode, AccessSettings, CloudflareSettings, PublicAddressTest } from '../types';
import { formatTimeAgo, splitList, waitText } from '../utils';
import { signInError } from './Gate';

type Notify = (msg: string, kind?: 'ok' | 'error' | 'info') => void;

const MODES: { id: AccessMode; label: string; hint: string }[] = [
  { id: 'external', label: 'Everyone with an account', hint: 'From anywhere, over HTTPS. All others only see the sign-in page.' },
  { id: 'local_only', label: 'Only this network', hint: 'Your home or office network, and Tailscale.' },
  { id: 'ip_allowlist', label: 'This network, and addresses I allow', hint: 'Enter the addresses below.' },
  { id: 'warp_only', label: 'Only through Cloudflare Access', hint: 'Cloudflare checks every visitor first. Needs the team domain below.' },
  { id: 'paused', label: 'Nobody for now', hint: 'Friends and agents stop at once. You can still sign in and switch this back.' },
];

const REASONS: Record<string, string> = {
  hub_paused: 'the Hub was paused',
  ip_blocklist: 'on your list of blocked addresses',
  auto_ban: 'too many failed sign-ins',
  geo_block: 'from a blocked country',
  geo_not_allowed: 'from a country you do not allow',
  local_only: 'not on this network',
  ip_not_allowed: 'not on your list of allowed addresses',
  plain_http: 'came without HTTPS',
  warp_missing_jwt: 'did not come through Cloudflare Access',
  warp_jwks_err: 'Cloudflare could not be asked',
  warp_invalid_jwt: 'Cloudflare Access did not vouch for them',
};

/** Fields of the form as typed. Lists are one text, so people can paste them. */
const typed = (s: AccessSettings) => ({
  access_mode: s.access_mode,
  public_url: s.public_url,
  trusted_proxies: s.trusted_proxies.join('\n'),
  ip_allowlist: s.ip_allowlist.join('\n'),
  ip_blocklist: s.ip_blocklist.join('\n'),
  geo_allow_countries: s.geo_allow_countries.join(', '),
  geo_block_countries: s.geo_block_countries.join(', '),
  auto_ban: s.auto_ban.enabled,
});
type Form = ReturnType<typeof typed>;

const CHECKS: Record<PublicAddressTest['step'], string> = {
  ok: 'This address leads here. Friends can join.',
  invalid_url: 'Enter the whole address, like https://skein.example.com.',
  https_required: 'The address must begin with https://.',
  dns_failed: 'This name is not known on the internet yet. Check its DNS entry. New ones can take a while.',
  tls_failed: 'The address answers, but its certificate is not valid. Check the HTTPS settings of your proxy.',
  unreachable:
    'No answer. Check that the proxy runs and passes visitors on to this Hub. Some routers do not let you reach your own address from inside, so also try it with your phone, without Wi-Fi.',
  wrong_service: 'Something else answers at this address, not this Hub.',
};

export function AccessPanel({ onNotify }: { onNotify: Notify }) {
  const [saved, setSaved] = useState<AccessSettings | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  /** A change the Hub refused because it would shut out the person making it. */
  const [lockout, setLockout] = useState<AccessChange | null>(null);
  const [checked, setChecked] = useState<PublicAddressTest | null>(null);
  const [busy, setBusy] = useState(false);

  async function act(run: () => Promise<AccessSettings>, done = '') {
    setBusy(true);
    try {
      const next = await run();
      setSaved(next);
      setForm(typed(next));
      setLockout(null);
      if (done) onNotify(done, 'ok');
    } catch (err) {
      onNotify(signInError(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  const change = (body: AccessChange, done = 'Saved') =>
    act(async () => {
      try {
        return await api.updateAccess(body);
      } catch (err) {
        if (err instanceof ApiError && err.code === 'ERR:LOCKOUT_GUARD') setLockout(body);
        throw err;
      }
    }, done);

  useEffect(() => void act(api.getAccess), []);
  if (!saved || !form) return null;

  const set = (part: Partial<Form>) => setForm({ ...form, ...part });
  const before = typed(saved);
  const isChanged = (Object.keys(before) as (keyof Form)[]).some((k) => before[k] !== form[k]);
  const behindCloudflare = saved.cloudflare.tunnel_configured;

  function submit(e: Event) {
    e.preventDefault();
    void change({
      access_mode: form!.access_mode,
      public_url: form!.public_url.trim(),
      trusted_proxies: splitList(form!.trusted_proxies),
      ip_allowlist: splitList(form!.ip_allowlist),
      ip_blocklist: splitList(form!.ip_blocklist),
      geo_allow_countries: splitList(form!.geo_allow_countries),
      geo_block_countries: splitList(form!.geo_block_countries),
      auto_ban: { ...saved!.auto_ban, enabled: form!.auto_ban },
    });
  }

  const list = (key: 'trusted_proxies' | 'ip_allowlist' | 'ip_blocklist', label: string, hint: string) => (
    <label class="field">
      <span>{label}</span>
      <textarea
        class="input mono"
        rows={3}
        spellcheck={false}
        value={form[key]}
        onInput={(e) => set({ [key]: (e.target as HTMLTextAreaElement).value })}
      />
      <small class="quiet">{hint}</small>
    </label>
  );

  const countries = (key: 'geo_allow_countries' | 'geo_block_countries', label: string) => (
    <label class="field">
      <span>{label}</span>
      <input
        class="input mono"
        placeholder="US, CA"
        value={form[key]}
        onInput={(e) => set({ [key]: (e.target as HTMLInputElement).value })}
      />
    </label>
  );

  return (
    <>
      <form class="stack" onSubmit={submit}>
        <section class="card stack">
          <div>
            <h2 class="card-title">Access from outside</h2>
            <p class="card-subtitle">
              The Hub sees you at <span class="mono">{saved.caller_ip}</span>
              {saved.caller_country && ` in ${saved.caller_country}`}.
            </p>
          </div>
          {saved.unknown_proxy && (
            <div class="warning-banner stack" role="status">
              <span>
                You came through a proxy at <span class="mono">{saved.unknown_proxy}</span> that this Hub does not know.
                Until you confirm it, all visitors look the same to the Hub, and address rules cannot tell them apart.
              </span>
              <div>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={busy}
                  onClick={() =>
                    void change(
                      { trusted_proxies: [...saved.trusted_proxies, saved.unknown_proxy!] },
                      'The Hub now believes this proxy'
                    )
                  }
                >
                  This is my proxy, trust it
                </button>
              </div>
            </div>
          )}
          <fieldset class="plain stack">
            <legend>Who can reach this Hub</legend>
            {MODES.map((m) => (
              <label class="switch-row" key={m.id}>
                <input
                  type="radio"
                  name="access-mode"
                  checked={form.access_mode === m.id}
                  disabled={m.id === 'warp_only' && !saved.cloudflare.team_domain}
                  onChange={() => set({ access_mode: m.id })}
                />
                <span>
                  {m.label}
                  <small class="quiet">{m.hint}</small>
                </span>
              </label>
            ))}
          </fieldset>
        </section>

        <section class="card stack">
          <div>
            <h2 class="card-title">Your own domain and proxy</h2>
            <p class="card-subtitle">
              Friends can only join over HTTPS. A reverse proxy such as BunkerWeb or Caddy, or a Cloudflare Tunnel,
              provides that and passes visitors on to this Hub at port 8787.{' '}
              <a
                href="https://github.com/paulsperfectpc/Skein/blob/main/docs/FRIEND_SHARING_PROXY.md"
                target="_blank"
                rel="noreferrer"
              >
                Settings for each proxy
              </a>
            </p>
          </div>
          <div class="field">
            <label for="public-address">Public address of this Hub</label>
            <div class="input-with-btn">
              <input
                id="public-address"
                class="input mono"
                type="url"
                placeholder="https://skein.example.com"
                value={form.public_url}
                onInput={(e) => {
                  set({ public_url: (e.target as HTMLInputElement).value });
                  setChecked(null);
                }}
              />
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                disabled={busy || !form.public_url.trim()}
                onClick={() => {
                  setBusy(true);
                  void api
                    .testPublicAddress(form.public_url.trim())
                    .then(setChecked, (err) => onNotify(signInError(err), 'error'))
                    .finally(() => setBusy(false));
                }}
              >
                Check
              </button>
            </div>
            <small class="quiet">Used in invite links and for signing in with GitHub, Google or Microsoft.</small>
          </div>
          {checked && (
            <div class={checked.ok ? 'info-banner' : 'warning-banner'} role="status">
              {CHECKS[checked.step]}
            </div>
          )}
          {list(
            'trusted_proxies',
            'Proxies this Hub believes',
            'The address your proxy has on the way to the Hub, one per line. Only a proxy on this list may tell the Hub who is visiting.'
          )}
        </section>

        <section class="card stack">
          <h2 class="card-title">Rules</h2>
          <div class="form-grid">
            {list('ip_allowlist', 'Allowed addresses', 'One per line, like 203.0.113.7 or 203.0.113.0/24.')}
            {list('ip_blocklist', 'Blocked addresses', 'These never get in, whatever else you chose.')}
          </div>
          {behindCloudflare && (
            <div class="form-grid">
              {countries('geo_allow_countries', 'Only allow these countries')}
              {countries('geo_block_countries', 'Block these countries')}
            </div>
          )}
          <label class="switch-row">
            <input
              type="checkbox"
              checked={form.auto_ban}
              onChange={(e) => set({ auto_ban: (e.target as HTMLInputElement).checked })}
            />
            <span>
              Block an address for {waitText(saved.auto_ban.ban_secs)} after {saved.auto_ban.max_failures} failed
              sign-ins
            </span>
          </label>
          {lockout && (
            <div class="warning-banner stack" role="alert">
              <span>
                Not saved: this would shut you out, because you are at <span class="mono">{saved.caller_ip}</span>. If you
                go on, only the computer that runs the Hub can undo it, with <code>skein ip-rules off</code> and a restart.
              </span>
              <div>
                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  disabled={busy}
                  onClick={() => void change({ ...lockout, force: true })}
                >
                  Save and shut me out
                </button>
              </div>
            </div>
          )}
          <button type="submit" class="btn btn-primary form-save" disabled={busy || !isChanged}>
            Save
          </button>
        </section>
      </form>

      <Blocked events={saved.recently_blocked} busy={busy} onUnblock={(ip, allow) => void act(() => api.unblock(ip, allow), `${ip} can come in again`)} />
      <Cloudflare saved={saved.cloudflare} busy={busy} onChange={change} onAct={act} />
    </>
  );
}

function Blocked({
  events,
  busy,
  onUnblock,
}: {
  events: AccessSettings['recently_blocked'];
  busy: boolean;
  onUnblock: (ip: string, allow: boolean) => void;
}) {
  // The list tells what happened, so an address stays on it after it may come in again.
  const [settled, setSettled] = useState<string[]>([]);
  // Newest first. One line per address and reason, however often it tried.
  const lines = [...new Map([...events].reverse().map((e) => [`${e.ip} ${e.reason}`, e])).values()].reverse().slice(0, 12);
  return (
    <section class="card">
      <h2 class="card-title">Turned away lately</h2>
      {lines.length === 0 && <p class="card-subtitle">Nobody since the Hub started.</p>}
      <ul class="rows">
        {lines.map((e) => (
          <li class="row" key={`${e.ip} ${e.reason}`}>
            <div class="row-main">
              <strong class="mono">{e.ip}</strong>
              <small>
                {[e.country, REASONS[e.reason] || e.reason, formatTimeAgo(e.at)].filter(Boolean).join(', ')}
              </small>
            </div>
            {['auto_ban', 'ip_blocklist', 'ip_not_allowed'].includes(e.reason) && !settled.includes(e.ip) && (
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy}
                onClick={() => {
                  onUnblock(e.ip, e.reason === 'ip_not_allowed');
                  setSettled([...settled, e.ip]);
                }}
              >
                {e.reason === 'ip_not_allowed' ? 'Allow' : 'Unblock'}
              </button>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

function Cloudflare({
  saved,
  busy,
  onChange,
  onAct,
}: {
  saved: CloudflareSettings;
  busy: boolean;
  onChange: (body: AccessChange, done?: string) => Promise<void>;
  onAct: (run: () => Promise<AccessSettings>) => Promise<void>;
}) {
  const [cf, setCf] = useState(saved);
  const [token, setToken] = useState('');
  useEffect(() => setCf(saved), [saved]);
  const set = (part: Partial<CloudflareSettings>) => setCf({ ...cf, ...part });
  const isChanged = !!token || (Object.keys(saved) as (keyof CloudflareSettings)[]).some((k) => saved[k] !== cf[k]);
  const canSync = saved.api_token_configured && !!saved.zone_id && !isChanged;

  const text = (key: 'team_domain' | 'aud' | 'zone_id', label: ComponentChildren, placeholder = '') => (
    <label class="field">
      <span>{label}</span>
      <input
        class="input mono"
        autocomplete="off"
        spellcheck={false}
        placeholder={placeholder}
        value={cf[key]}
        onInput={(e) => set({ [key]: (e.target as HTMLInputElement).value })}
      />
    </label>
  );
  const check = (key: 'tunnel_configured' | 'always_use_https' | 'browser_integrity_check' | 'hsts_enabled', label: string) => (
    <label class="switch-row">
      <input type="checkbox" checked={cf[key]} onChange={(e) => set({ [key]: (e.target as HTMLInputElement).checked })} />
      <span>{label}</span>
    </label>
  );

  return (
    <details class="card provider" open={saved.tunnel_configured}>
      <summary>
        <strong>Cloudflare</strong>
        <span class="quiet">{saved.tunnel_configured ? 'In front of this Hub' : 'Not used'}</span>
      </summary>
      <form
        class="stack"
        onSubmit={(e) => {
          e.preventDefault();
          const { tunnel_configured, team_domain, aud, zone_id, always_use_https, browser_integrity_check, hsts_enabled } = cf;
          void onChange({
            cloudflare: {
              tunnel_configured,
              team_domain: team_domain.trim(),
              aud: aud.trim(),
              zone_id: zone_id.trim(),
              always_use_https,
              browser_integrity_check,
              hsts_enabled,
              security_level: cf.security_level,
              min_tls_version: cf.min_tls_version,
              ...(token && { api_token: token.trim() }),
            },
          }).then(() => setToken(''));
        }}
      >
        <p class="card-subtitle">
          A Cloudflare Tunnel gives this Hub an HTTPS address without opening a port on your router. Create the tunnel
          in the Cloudflare dashboard and point it at <span class="mono">http://skein-hub:8787</span>. Then start the
          connector with your tunnel token:
        </p>
        <pre class="prompt-box">CLOUDFLARE_TUNNEL_TOKEN=... docker compose --profile cloudflare up -d</pre>
        {check('tunnel_configured', 'All visitors from outside come through Cloudflare')}
        <div class="form-grid">
          {text('team_domain', 'Team domain, for Cloudflare Access', 'myteam.cloudflareaccess.com')}
          {text('aud', 'Audience tag of the Access application')}
        </div>
        <div class="form-grid">
          {text('zone_id', 'Zone ID of your domain')}
          <label class="field">
            <span>API token that may edit zone settings</span>
            <input
              class="input mono"
              type="password"
              autocomplete="off"
              placeholder={saved.api_token_configured ? 'Saved. Leave empty to keep it.' : ''}
              value={token}
              onInput={(e) => setToken((e.target as HTMLInputElement).value)}
            />
          </label>
        </div>
        <div class="form-grid">
          <label class="field">
            <span>How strict Cloudflare is with visitors</span>
            <select
              class="select"
              value={cf.security_level}
              onChange={(e) => set({ security_level: (e.target as HTMLSelectElement).value })}
            >
              <option value="essentially_off">Hardly at all</option>
              <option value="low">Low</option>
              <option value="medium">Medium</option>
              <option value="high">High</option>
              <option value="under_attack">Under attack: check every visitor</option>
            </select>
          </label>
          <label class="field">
            <span>Oldest TLS version allowed</span>
            <select
              class="select"
              value={cf.min_tls_version}
              onChange={(e) => set({ min_tls_version: (e.target as HTMLSelectElement).value })}
            >
              <option value="1.2">1.2</option>
              <option value="1.3">1.3</option>
            </select>
          </label>
        </div>
        {check('always_use_https', 'Send visitors from http to https')}
        {check('hsts_enabled', 'Tell browsers to only use HTTPS here for a year')}
        {check('browser_integrity_check', 'Turn away clients that look like bad bots')}
        {cf.security_level === 'under_attack' && (
          <div class="warning-banner">Agents and computers cannot pass that check. They lose their connection to this Hub.</div>
        )}
        {saved.last_sync_message && (
          <div class={saved.last_sync_ok ? 'info-banner' : 'warning-banner'} role="status">
            {saved.last_sync_message}
            {saved.last_sync_at && `, ${formatTimeAgo(saved.last_sync_at)}`}
          </div>
        )}
        <div class="pill-row form-end">
          <button
            type="button"
            class="btn"
            disabled={busy || !canSync}
            onClick={() => void onAct(api.importFromCloudflare)}
          >
            Read from Cloudflare
          </button>
          <button
            type="button"
            class="btn"
            disabled={busy || !canSync}
            onClick={() => void onAct(api.sendToCloudflare)}
          >
            Send to Cloudflare
          </button>
          <button type="submit" class="btn btn-primary" disabled={busy || !isChanged}>
            Save
          </button>
        </div>
      </form>
    </details>
  );
}
