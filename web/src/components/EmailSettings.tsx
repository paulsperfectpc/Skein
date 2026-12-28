import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { EmailConfig } from '../types';
import { formatTimeAgo } from '../utils';
import { signInError } from './Gate';

interface EmailSettingsProps {
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const PORTS: Record<EmailConfig['security'], number> = { starttls: 587, tls: 465, none: 25 };

/** The mailbox this Hub sends invites from. */
export function EmailSettings({ onNotify }: EmailSettingsProps) {
  const [saved, setSaved] = useState<EmailConfig | null>(null);
  const [form, setForm] = useState<EmailConfig | null>(null);
  const [password, setPassword] = useState('');
  const [to, setTo] = useState('');
  const [busy, setBusy] = useState(false);

  const show = (config: EmailConfig) => {
    setSaved(config);
    setForm(config);
  };

  async function act(run: () => Promise<void>) {
    setBusy(true);
    try {
      await run();
    } catch (err) {
      onNotify(signInError(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => void act(async () => show(await api.getEmail())), []);
  if (!saved || !form) return null;

  const set = (part: Partial<EmailConfig>) => setForm({ ...form, ...part });
  const isChanged = !!password || (Object.keys(form) as (keyof EmailConfig)[]).some((k) => form[k] !== saved[k]);
  const text = (key: 'host' | 'username' | 'from_address' | 'from_name', label: string, placeholder = '') => (
    <label class="field">
      <span>{label}</span>
      <input
        class="input"
        type={key === 'from_address' ? 'email' : 'text'}
        autocomplete="off"
        placeholder={placeholder}
        value={form[key]}
        onInput={(e) => set({ [key]: (e.target as HTMLInputElement).value })}
      />
    </label>
  );

  return (
    <details class="card provider">
      <summary>
        <strong>Invites by email</strong>
        <span class="quiet">{!saved.enabled ? 'Off' : saved.last_test?.ok ? 'On, tested' : 'On, not tested yet'}</span>
      </summary>
      <form
        class="stack"
        onSubmit={(e) => {
          e.preventDefault();
          void act(async () => {
            show(await api.saveEmail({ ...form, password: password || undefined }));
            setPassword('');
            onNotify('Saved', 'ok');
          });
        }}
      >
        <p class="card-subtitle">
          The Hub sends through a mailbox you already have. Your provider lists these details under SMTP. Many ask for an
          app password instead of your normal one.
        </p>
        {saved.last_test && (
          <div class={saved.last_test.ok ? 'info-banner' : 'warning-banner'} role="status">
            {saved.last_test.message}, {formatTimeAgo(saved.last_test.at)}
          </div>
        )}
        <div class="form-grid">
          {text('host', 'Mail server', 'smtp.example.com')}
          <label class="field">
            <span>Encryption</span>
            <select
              class="select"
              value={form.security}
              onChange={(e) => {
                const security = (e.target as HTMLSelectElement).value as EmailConfig['security'];
                set({ security, port: PORTS[security] });
              }}
            >
              <option value="starttls">STARTTLS</option>
              <option value="tls">TLS</option>
              <option value="none">None, only for a server at home</option>
            </select>
          </label>
          <label class="field">
            <span>Port</span>
            <input
              class="input"
              type="number"
              min="1"
              max="65535"
              value={form.port}
              onInput={(e) => set({ port: Number((e.target as HTMLInputElement).value) })}
            />
          </label>
        </div>
        <div class="form-grid">
          {text('username', 'User name')}
          <label class="field">
            <span>Password</span>
            <input
              class="input"
              type="password"
              autocomplete="off"
              placeholder={saved.password_set ? 'Saved. Leave empty to keep it.' : ''}
              value={password}
              onInput={(e) => setPassword((e.target as HTMLInputElement).value)}
            />
          </label>
        </div>
        <div class="form-grid">
          {text('from_address', 'Send from', 'skein@example.com')}
          {text('from_name', 'Name of the sender')}
        </div>
        <label class="switch-row">
          <input
            type="checkbox"
            checked={form.enabled}
            onChange={(e) => set({ enabled: (e.target as HTMLInputElement).checked })}
          />
          <span>Offer to send invites by email</span>
        </label>
        <button type="submit" class="btn btn-primary form-save" disabled={busy || !isChanged}>
          Save
        </button>
      </form>
      {saved.host && !isChanged && (
        <form
          class="stack"
          onSubmit={(e) => {
            e.preventDefault();
            void act(async () => {
              const { last_test } = await api.testEmail(to.trim());
              show({ ...saved, last_test });
              onNotify(last_test.ok ? 'Sent. Look in your inbox.' : last_test.message, last_test.ok ? 'ok' : 'error');
            });
          }}
        >
          <label class="field">
            <span>Send a test to</span>
            <input
              class="input"
              type="email"
              required
              value={to}
              onInput={(e) => setTo((e.target as HTMLInputElement).value)}
            />
          </label>
          <button type="submit" class="btn form-save" disabled={busy || !to.trim()}>
            Send test
          </button>
        </form>
      )}
    </details>
  );
}
