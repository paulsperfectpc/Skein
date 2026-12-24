import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { guest } from '../guest';
import type { PlanMeta, PlanSection, PlanSectionContent } from '../types';
import { formatTimeAgo, renderMarkdownSafe } from '../utils';

interface PlansPageProps {
  project: string;
  sprint: string;
  plans: PlanMeta[];
  onUploaded: () => Promise<void>;
  onNotify: (msg: string, kind?: 'ok' | 'error' | 'info') => void;
}

export function PlansPage({
  project,
  sprint,
  plans,
  onUploaded,
  onNotify,
}: PlansPageProps) {
  const [selectedPlanId, setSelectedPlanId] = useState('');
  const [toc, setToc] = useState<PlanSection[]>([]);
  const [selectedSlug, setSelectedSlug] = useState('');
  const [section, setSection] = useState<PlanSectionContent | null>(null);
  const [rawContent, setRawContent] = useState('');
  const [viewMode, setViewMode] = useState<'section' | 'full'>('section');
  const [loadingPlan, setLoadingPlan] = useState(false);

  const [dragging, setDragging] = useState(false);
  const [uploadTitle, setUploadTitle] = useState('');
  const [uploadSprint, setUploadSprint] = useState(sprint);
  const [uploadFormat, setUploadFormat] = useState<'md' | 'html'>('md');
  const [uploadContent, setUploadContent] = useState('');
  const [uploading, setUploading] = useState(false);
  const [showEditor, setShowEditor] = useState(false);

  useEffect(() => {
    setUploadSprint(sprint);
  }, [sprint]);

  useEffect(() => {
    if (plans.length > 0 && !plans.some((p) => p.id === selectedPlanId)) {
      setSelectedPlanId(plans[0].id);
    } else if (plans.length === 0) {
      setSelectedPlanId('');
      setToc([]);
      setSection(null);
      setRawContent('');
    }
  }, [plans, selectedPlanId]);

  const activePlan = plans.find((p) => p.id === selectedPlanId) || null;

  useEffect(() => {
    if (!selectedPlanId) return;
    let cancelled = false;
    setLoadingPlan(true);
    Promise.allSettled([
      api.getPlanToc(project, selectedPlanId),
      api.getPlanRaw(project, selectedPlanId),
    ]).then(([tocRes, rawRes]) => {
      if (cancelled) return;
      if (tocRes.status === 'fulfilled') {
        const secs = tocRes.value.sections || [];
        setToc(secs);
        if (secs.length > 0) setSelectedSlug(secs[0].slug);
        else {
          setSelectedSlug('');
          setSection(null);
        }
      } else {
        setToc([]);
      }
      if (rawRes.status === 'fulfilled') setRawContent(rawRes.value);
      else setRawContent('');
      setLoadingPlan(false);
    });
    return () => {
      cancelled = true;
    };
  }, [project, selectedPlanId]);

  useEffect(() => {
    if (!selectedPlanId || !selectedSlug) {
      setSection(null);
      return;
    }
    let cancelled = false;
    api
      .getPlanSection(project, selectedPlanId, selectedSlug)
      .then((res) => {
        if (!cancelled) setSection(res);
      })
      .catch(() => {
        if (!cancelled) setSection(null);
      });
    return () => {
      cancelled = true;
    };
  }, [project, selectedPlanId, selectedSlug]);

  async function ingestFile(file: File) {
    const ext =
      file.name.toLowerCase().endsWith('.html') || file.name.toLowerCase().endsWith('.htm')
        ? 'html'
        : 'md';
    const text = await file.text();
    const title = file.name.replace(/\.(md|markdown|html|htm)$/i, '');
    setUploading(true);
    try {
      const res = await api.uploadPlan(project, {
        sprint: uploadSprint.trim() || sprint,
        title,
        format: ext,
        content: text,
      });
      await onUploaded();
      if (res.plan?.id) setSelectedPlanId(res.plan.id);
      onNotify(`Uploaded plan "${title}" (${ext.toUpperCase()})`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Plan upload failed', 'error');
    } finally {
      setUploading(false);
    }
  }

  async function handleManualUpload(e: Event) {
    e.preventDefault();
    if (!uploadTitle.trim() || !uploadContent.trim()) return;
    setUploading(true);
    try {
      const res = await api.uploadPlan(project, {
        sprint: uploadSprint.trim() || sprint,
        title: uploadTitle.trim(),
        format: uploadFormat,
        content: uploadContent,
      });
      await onUploaded();
      if (res.plan?.id) setSelectedPlanId(res.plan.id);
      setUploadContent('');
      setUploadTitle('');
      setShowEditor(false);
      onNotify(`Saved sprint plan (${uploadFormat.toUpperCase()})`, 'ok');
    } catch (err) {
      onNotify(err instanceof Error ? err.message : 'Plan upload failed', 'error');
    } finally {
      setUploading(false);
    }
  }

  return (
    <div class="page-wrap">
      <div class="page-header">
        <div>
          <h1 class="page-title">
            ▤ Plans
            <span class="badge">{plans.length}</span>
          </h1>
          <p class="page-subtitle">
            Drop <code class="mono">.md</code> or <code class="mono">.html</code> sprint plans —
            indexed by heading TOC so agents load only the sections they need.
          </p>
        </div>

        {!guest() && (<div style="display:flex;gap:8px;flex-wrap:wrap">
          <button
            type="button"
            class="btn"
            onClick={() => document.getElementById('plan-file-input-v2')?.click()}
          >
            Upload File
          </button>
          <button
            type="button"
            class="btn btn-primary"
            onClick={() => setShowEditor((s) => !s)}
          >
            {showEditor ? 'Close Editor' : '+ Paste Plan'}
          </button>
        </div>)}
      </div>

      {/* Compact Drag-and-Drop Strip */}
      <div
        hidden={!!guest()}
        class={`dropzone ${dragging ? 'dragging' : ''}`}
        onDragOver={(e) => {
          e.preventDefault();
          setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(e) => {
          e.preventDefault();
          setDragging(false);
          const file = e.dataTransfer?.files?.[0];
          if (file) void ingestFile(file);
        }}
        onClick={() => document.getElementById('plan-file-input-v2')?.click()}
      >
        <input
          id="plan-file-input-v2"
          type="file"
          accept=".md,.markdown,.html,.htm,text/markdown,text/html"
          style="display:none"
          onChange={(e) => {
            const file = (e.target as HTMLInputElement).files?.[0];
            if (file) void ingestFile(file);
            (e.target as HTMLInputElement).value = '';
          }}
        />
        <div style="font-weight:650">
          {uploading ? 'Indexing plan TOC…' : 'Drop a .md or .html sprint plan here'}
        </div>
        <div style="font-size:12px;color:var(--text-muted)">
          Target: <span class="mono">{project}/{uploadSprint}</span>
        </div>
      </div>

      {showEditor && (
        <section class="card">
          <form onSubmit={handleManualUpload} style="display:flex;flex-direction:column;gap:10px">
            <div class="form-grid">
              <div class="field">
                <label>Plan Title</label>
                <input
                  class="input"
                  required
                  placeholder="Sprint 2 Master Plan"
                  value={uploadTitle}
                  onInput={(e) => setUploadTitle((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label>Sprint</label>
                <input
                  class="input mono"
                  value={uploadSprint}
                  onInput={(e) => setUploadSprint((e.target as HTMLInputElement).value)}
                />
              </div>
              <div class="field">
                <label>Format</label>
                <select
                  class="select"
                  value={uploadFormat}
                  onChange={(e) =>
                    setUploadFormat((e.target as HTMLSelectElement).value as 'md' | 'html')
                  }
                >
                  <option value="md">Markdown (.md)</option>
                  <option value="html">HTML (.html)</option>
                </select>
              </div>
            </div>
            <textarea
              class="textarea mono"
              style="min-height:150px"
              required
              placeholder="# Sprint Plan&#10;## 1. Objectives&#10;..."
              value={uploadContent}
              onInput={(e) => setUploadContent((e.target as HTMLTextAreaElement).value)}
            />
            <div style="display:flex;justify-content:flex-end;gap:8px">
              <button type="button" class="btn btn-sm" onClick={() => setShowEditor(false)}>
                Cancel
              </button>
              <button type="submit" class="btn btn-sm btn-primary" disabled={uploading}>
                {uploading ? 'Indexing…' : 'Upload & Index'}
              </button>
            </div>
          </form>
        </section>
      )}

      {/* Clean TOC Sidebar + Section Reader */}
      <div class="two-col-sidebar">
        <aside class="card">
          <div class="card-header">
            <h2 class="card-title">Plans ({plans.length})</h2>
          </div>
          {plans.length === 0 ? (
            <div class="empty-state" style="padding:16px 8px">
              No plans uploaded yet.
            </div>
          ) : (
            <div style="display:flex;flex-direction:column;gap:5px;margin-bottom:14px">
              {plans.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  class={`settings-nav-btn ${selectedPlanId === p.id ? 'active' : ''}`}
                  style="justify-content:space-between;width:100%"
                  onClick={() => setSelectedPlanId(p.id)}
                >
                  <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                    {p.title}
                  </span>
                  <span class="mono" style="font-size:10.5px;color:var(--text-dim)">
                    {p.format.toUpperCase()}
                  </span>
                </button>
              ))}
            </div>
          )}

          {toc.length > 0 && (
            <>
              <div style="font-size:11px;font-weight:700;color:var(--text-dim);text-transform:uppercase;margin:8px 0 6px">
                Sections
              </div>
              <div style="display:flex;flex-direction:column;gap:3px">
                {toc.map((s) => (
                  <button
                    key={s.slug}
                    type="button"
                    class={`settings-nav-btn ${
                      viewMode === 'section' && selectedSlug === s.slug ? 'active' : ''
                    }`}
                    style={{
                      justifyContent: 'space-between',
                      padding: '6px 8px',
                      paddingLeft: `${8 + Math.max(0, s.level - 1) * 10}px`,
                      fontSize: '12px',
                    }}
                    onClick={() => {
                      setViewMode('section');
                      setSelectedSlug(s.slug);
                    }}
                  >
                    <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                      {s.heading}
                    </span>
                    <span class="mono" style="font-size:10px;color:var(--text-dim)">
                      ~{s.est_tokens}t
                    </span>
                  </button>
                ))}
              </div>
            </>
          )}
        </aside>

        <section class="card">
          <div class="card-header">
            <div>
              <h2 class="card-title">{activePlan ? activePlan.title : 'Select a plan'}</h2>
              {activePlan && (
                <p class="card-subtitle">
                  sprint:{activePlan.sprint} · {activePlan.format.toUpperCase()} ·{' '}
                  {formatTimeAgo(activePlan.created_at)}
                </p>
              )}
            </div>
            {activePlan && (
              <div style="display:flex;gap:6px">
                <button
                  type="button"
                  class={`btn btn-sm ${viewMode === 'section' ? 'btn-primary' : ''}`}
                  onClick={() => setViewMode('section')}
                  disabled={toc.length === 0}
                >
                  Section View
                </button>
                <button
                  type="button"
                  class={`btn btn-sm ${viewMode === 'full' ? 'btn-primary' : ''}`}
                  onClick={() => setViewMode('full')}
                >
                  Full Plan
                </button>
              </div>
            )}
          </div>

          {loadingPlan ? (
            <div class="empty-state">Loading plan…</div>
          ) : !activePlan ? (
            <div class="empty-state">Upload a Markdown or HTML sprint plan to browse it here.</div>
          ) : activePlan.format === 'html' && viewMode === 'full' ? (
            <iframe
              title={activePlan.title}
              sandbox=""
              srcDoc={rawContent}
              style="width:100%;height:620px;border:1px solid var(--border);border-radius:8px;background:#fff"
            />
          ) : viewMode === 'section' && section ? (
            <div
              class="md-view"
              dangerouslySetInnerHTML={{
                __html: renderMarkdownSafe(`## ${section.heading}\n\n${section.content}`),
              }}
            />
          ) : (
            <div
              class="md-view"
              dangerouslySetInnerHTML={{
                __html: renderMarkdownSafe(rawContent || 'No content available.'),
              }}
            />
          )}
        </section>
      </div>
    </div>
  );
}
