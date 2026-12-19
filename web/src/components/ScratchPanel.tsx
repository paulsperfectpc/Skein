import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import type { ScratchConfig, ScratchObject } from '../types';
import { copyText, displayHandle, formatBytes, formatTimeAgo, formatTtl } from '../utils';

interface ScratchPanelProps {
  project: string;
  config: ScratchConfig | null;
  objects: ScratchObject[];
  onRefresh: () => Promise<void>;
  onPreview: (handle: string) => void;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;

const QUOTA_PRESETS = [
  { label: '256 MiB', bytes: 256 * MIB },
  { label: '512 MiB', bytes: 512 * MIB },
  { label: '1 GiB', bytes: 1 * GIB },
  { label: '2 GiB (Default)', bytes: 2 * GIB },
  { label: '5 GiB', bytes: 5 * GIB },
  { label: '10 GiB', bytes: 10 * GIB },
  { label: '25 GiB', bytes: 25 * GIB },
  { label: '50 GiB', bytes: 50 * GIB },
];

const TTL_OPTIONS = [
  { label: '1 hour', secs: 3600 },
  { label: '24 hours', secs: 86400 },
  { label: '72 hours (Default)', secs: 259200 },
  { label: '7 days', secs: 604800 },
  { label: '30 days', secs: 2592000 },
];

// Logarithmic slider mapping 256 MiB (0) -> 64 GiB (1000)
const MIN_LOG = Math.log2(256 * MIB);
const MAX_LOG = Math.log2(64 * GIB);

function bytesToSlider(bytes: number): number {
  const clamped = Math.max(256 * MIB, Math.min(64 * GIB, bytes));
  return Math.round(((Math.log2(clamped) - MIN_LOG) / (MAX_LOG - MIN_LOG)) * 1000);
}

function sliderToBytes(pos: number): number {
  const raw = Math.pow(2, MIN_LOG + (pos / 1000) * (MAX_LOG - MIN_LOG));
  // Round to nearest 64 MiB step for clean quotas
  return Math.max(256 * MIB, Math.round(raw / (64 * MIB)) * (64 * MIB));
}

export function ScratchPanel({
  project,
  config,
  objects,
  onRefresh,
  onPreview,
  onNotify,
}: ScratchPanelProps) {
  const currentMax = config?.max_bytes ?? 2 * GIB;
  const usedBytes = config?.used_bytes ?? 0;
  const currentTtl = config?.default_ttl_secs ?? 259200;

  const [targetBytes, setTargetBytes] = useState<number>(currentMax);
  const [customGb, setCustomGb] = useState<string>((currentMax / GIB).toFixed(2));
  const [targetTtl, setTargetTtl] = useState<number>(currentTtl);
  const [savingConfig, setSavingConfig] = useState(false);

  const [dragging, setDragging] = useState(false);
  const [uploadTaskId, setUploadTaskId] = useState('');
  const [uploadPin, setUploadPin] = useState(false);
  const [uploading, setUploading] = useState(false);

  useEffect(() => {
    setTargetBytes(currentMax);
    setCustomGb((currentMax / GIB).toFixed(2));
  }, [currentMax]);

  useEffect(() => {
    setTargetTtl(currentTtl);
  }, [currentTtl]);

  const usagePct = currentMax > 0 ? Math.min(100, (usedBytes / currentMax) * 100) : 0;

  async function applyQuota() {
    if (targetBytes < 256 * MIB) {
      onNotify('Minimum scratch quota floor is 256 MiB.', 'error');
      return;
    }
    setSavingConfig(true);
    try {
      await api.updateScratchConfig({
        max_bytes: targetBytes,
        default_ttl_secs: targetTtl,
      });
      await onRefresh();
      onNotify(
        `Resized SCRATCH_POOL live to ${formatBytes(targetBytes)} (TTL ${formatTtl(targetTtl)})`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Resize failed', 'error');
    } finally {
      setSavingConfig(false);
    }
  }

  async function handleFiles(files: FileList | null) {
    if (!files || files.length === 0) return;
    setUploading(true);
    try {
      for (const file of Array.from(files)) {
        const res = await api.uploadScratch(project, file, {
          filename: file.name,
          task_id: uploadTaskId.trim() || undefined,
          uploader: 'WebUI',
          ttl_secs: targetTtl,
          pin: uploadPin,
        });
        onNotify(`Uploaded ${file.name} → ${displayHandle(res.handle)}`, 'ok');
      }
      await onRefresh();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Upload failed', 'error');
    } finally {
      setUploading(false);
    }
  }

  async function handlePinToggle(obj: ScratchObject) {
    try {
      await api.toggleScratchPin(project, obj.handle, !obj.pinned);
      await onRefresh();
      onNotify(
        `${displayHandle(obj.handle)} ${!obj.pinned ? 'pinned (protected from TTL/LRU)' : 'unpinned'}`,
        'ok'
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Pin update failed', 'error');
    }
  }

  async function handleDelete(obj: ScratchObject) {
    try {
      await api.deleteScratch(project, obj.handle);
      await onRefresh();
      onNotify(`Deleted ${displayHandle(obj.handle)}`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Delete failed', 'error');
    }
  }

  return (
    <div style="display:flex;flex-direction:column;gap:16px">
      {/* Live Flexible Quota Size Control */}
      <section class="card">
        <div class="card-header">
          <div>
            <h2 class="card-title">
              Flexible Scratch Pool Quota
              <span class="badge badge-accent">{formatBytes(currentMax)} cap</span>
              <span class="badge">{objects.length} objects</span>
            </h2>
            <p class="card-subtitle">
              NATS JetStream Object Store (`zstd` + SHA-256). Defaults to 2 GiB — resize live from
              256 MiB up to 25 GiB+ with zero data wipe. Shrinking below usage gracefully LRU-evicts
              oldest unpinned artifacts.
            </p>
          </div>
          <span class="mono" style="font-size:13px;font-weight:700">
            {formatBytes(usedBytes)} / {formatBytes(currentMax)} ({usagePct.toFixed(1)}%)
          </span>
        </div>

        <div class="progress-track" style="height:10px;margin-bottom:14px">
          <div
            class={`progress-fill ${usagePct > 85 ? 'warn' : ''}`}
            style={{ width: `${usagePct}%` }}
          />
        </div>

        <div style="display:flex;flex-direction:column;gap:12px">
          <div>
            <div style="display:flex;justify-content:space-between;font-size:12px;margin-bottom:4px">
              <span style="color:var(--text-muted)">Live Quota Size Slider (256 MiB – 64 GiB)</span>
              <span class="mono" style="font-weight:700;color:var(--accent)">
                Target: {formatBytes(targetBytes)}
              </span>
            </div>
            <input
              type="range"
              class="quota-slider"
              min="0"
              max="1000"
              value={bytesToSlider(targetBytes)}
              onInput={(e) => {
                const next = sliderToBytes(Number((e.target as HTMLInputElement).value));
                setTargetBytes(next);
                setCustomGb((next / GIB).toFixed(2));
              }}
            />
          </div>

          {/* Preset Pills */}
          <div class="pill-row" style="margin-bottom:0">
            {QUOTA_PRESETS.map((p) => (
              <button
                key={p.label}
                type="button"
                class={`filter-pill ${targetBytes === p.bytes ? 'active' : ''}`}
                onClick={() => {
                  setTargetBytes(p.bytes);
                  setCustomGb((p.bytes / GIB).toFixed(2));
                }}
              >
                {p.label}
              </button>
            ))}
          </div>

          <div class="composer-row" style="justify-content:space-between">
            <div class="composer-row">
              <label style="font-size:12px;color:var(--text-muted)">Custom GiB:</label>
              <input
                class="input mono"
                type="number"
                step="0.25"
                min="0.25"
                style="width:100px"
                value={customGb}
                onInput={(e) => {
                  const val = (e.target as HTMLInputElement).value;
                  setCustomGb(val);
                  const num = parseFloat(val);
                  if (Number.isFinite(num) && num >= 0.25) {
                    setTargetBytes(Math.round(num * GIB));
                  }
                }}
              />
              <label style="font-size:12px;color:var(--text-muted)">Default TTL:</label>
              <select
                class="select"
                value={String(targetTtl)}
                onChange={(e) => setTargetTtl(Number((e.target as HTMLSelectElement).value))}
              >
                {TTL_OPTIONS.map((o) => (
                  <option key={o.secs} value={String(o.secs)}>
                    {o.label}
                  </option>
                ))}
              </select>
            </div>

            <button
              class="btn btn-primary"
              type="button"
              disabled={savingConfig}
              onClick={applyQuota}
            >
              {savingConfig ? 'Applying live resize…' : 'Apply Quota & TTL'}
            </button>
          </div>
        </div>
      </section>

      {/* Upload Dropzone */}
      <section class="card">
        <div class="card-header">
          <h3 class="card-title">Upload Artifact to Scratch Pool</h3>
          <div class="composer-row">
            <input
              class="input mono"
              style="width:120px"
              placeholder="Task ID (opt)"
              value={uploadTaskId}
              onInput={(e) => setUploadTaskId((e.target as HTMLInputElement).value)}
            />
            <label style="display:inline-flex;align-items:center;gap:5px;font-size:12.5px;cursor:pointer">
              <input
                type="checkbox"
                checked={uploadPin}
                onChange={(e) => setUploadPin((e.target as HTMLInputElement).checked)}
              />
              Pin (protect from TTL/LRU)
            </label>
          </div>
        </div>

        <div
          class={`dropzone ${dragging ? 'dragging' : ''}`}
          onDragOver={(e) => {
            e.preventDefault();
            setDragging(true);
          }}
          onDragLeave={() => setDragging(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragging(false);
            void handleFiles(e.dataTransfer?.files || null);
          }}
          onClick={() => document.getElementById('scratch-file-input')?.click()}
        >
          <input
            id="scratch-file-input"
            type="file"
            multiple
            style="display:none"
            onChange={(e) => {
              void handleFiles((e.target as HTMLInputElement).files);
              (e.target as HTMLInputElement).value = '';
            }}
          />
          <div style="font-weight:700">
            {uploading ? 'Compressing & uploading…' : 'Drop diffs, logs, screenshots, or datasets'}
          </div>
          <div style="font-size:12px;color:var(--text-muted)">
            Returns a 15-token `#o&lt;handle&gt;` reference usable in any task or message.
          </div>
        </div>
      </section>

      {/* Objects Table */}
      <section class="card">
        <div class="card-header">
          <h3 class="card-title">Stored Scratch Artifacts ({objects.length})</h3>
        </div>
        {objects.length === 0 ? (
          <div class="empty-state">Scratch Pool is empty for project `{project}`.</div>
        ) : (
          <div class="table-wrap">
            <table class="data-table">
              <thead>
                <tr>
                  <th>Handle</th>
                  <th>Filename</th>
                  <th>Size</th>
                  <th>Task / Uploader</th>
                  <th>TTL / Pin</th>
                  <th>Created</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {objects.map((obj) => (
                  <tr key={obj.handle}>
                    <td>
                      <button
                        type="button"
                        class="scratch-chip"
                        onClick={async () => {
                          const h = displayHandle(obj.handle);
                          await copyText(h);
                          onNotify(`Copied ${h}`, 'ok');
                        }}
                        title="Click to copy short handle"
                      >
                        {displayHandle(obj.handle)}
                      </button>
                    </td>
                    <td>
                      <div style="font-weight:600">{obj.filename}</div>
                      {obj.sha256 && (
                        <div class="mono" style="font-size:11px;color:var(--text-dim)">
                          sha256:{obj.sha256.slice(0, 12)}
                        </div>
                      )}
                    </td>
                    <td class="mono">
                      {formatBytes(obj.raw_bytes ?? obj.size_bytes)}
                      {(obj.stored_bytes ?? obj.compressed_bytes) ? (
                        <div style="font-size:11px;color:var(--green)">
                          zstd: {formatBytes(obj.stored_bytes ?? obj.compressed_bytes)}
                        </div>
                      ) : null}
                    </td>
                    <td>
                      {obj.task_id && <span class="badge">{obj.task_id}</span>}{' '}
                      <span style="font-size:12px;color:var(--text-muted)">
                        {obj.uploader || '—'}
                      </span>
                    </td>
                    <td>
                      {obj.pinned ? (
                        <span class="badge badge-amber">📌 Pinned</span>
                      ) : (
                        <span class="badge">{formatTtl(obj.ttl_secs ?? currentTtl)}</span>
                      )}
                    </td>
                    <td style="font-size:12px;color:var(--text-muted)">
                      {formatTimeAgo(obj.created_at)}
                    </td>
                    <td>
                      <div style="display:flex;gap:5px;flex-wrap:wrap">
                        <button
                          class="btn btn-sm"
                          type="button"
                          onClick={() => onPreview(obj.handle)}
                        >
                          Preview
                        </button>
                        <a
                          class="btn btn-sm"
                          href={api.scratchDownloadUrl(project, obj.handle)}
                          download={obj.filename}
                        >
                          Download
                        </a>
                        <button
                          class="btn btn-sm"
                          type="button"
                          onClick={() => void handlePinToggle(obj)}
                        >
                          {obj.pinned ? 'Unpin' : 'Pin'}
                        </button>
                        <button
                          class="btn btn-sm btn-danger"
                          type="button"
                          onClick={() => void handleDelete(obj)}
                        >
                          Delete
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}
