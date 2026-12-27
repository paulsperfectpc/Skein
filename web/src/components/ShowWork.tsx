import { useEffect, useState } from 'preact/hooks';
import { api } from '../api';
import { mergeSteps, stepText } from '../chat';
import type { WorkStep } from '../types';
import { store, stored } from '../utils';

/** What an agent thought and did for one answer. Closed until someone wants to see it. */
export function ShowWork({
  project,
  wakeId,
  live,
  news,
}: {
  project: string;
  wakeId: string;
  live: boolean;
  /** Steps that arrived since the page was opened. */
  news: WorkStep[];
}) {
  const [open, setOpen] = useState(() => live && stored('skein_show_work', '') === 'yes');
  const [past, setPast] = useState<WorkStep[] | null>(null);
  useEffect(() => {
    if (!open) return;
    let on = true;
    api.listSteps(project, wakeId).then(
      (r) => on && setPast(r.steps || []),
      () => on && setPast([])
    );
    return () => {
      on = false;
    };
  }, [open, wakeId]);

  const steps = mergeSteps(past || [], news);
  return (
    <div class="work">
      <button
        type="button"
        class="link quiet"
        aria-expanded={open}
        onClick={() => {
          setOpen(!open);
          if (live) store('skein_show_work', open ? '' : 'yes');
        }}
      >
        {open ? 'Hide work' : 'Show work'}
      </button>
      {open && (
        <div class="work-steps" aria-live="off">
          <ol>
            {steps.map((s) => {
              const { does, what } = stepText(s);
              return (
                <li key={s.n} class={`work-${s.kind}`}>
                  {does} {what && <code>{what}</code>}
                </li>
              );
            })}
            {!steps.length && (
              <li>
                {!past
                  ? 'Loading…'
                  : live
                  ? 'Nothing to see yet.'
                  : 'No steps are stored for this answer. They are kept for 3 days.'}
              </li>
            )}
          </ol>
        </div>
      )}
    </div>
  );
}
