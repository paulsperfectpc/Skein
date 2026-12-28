import { useState } from 'preact/hooks';
import { api } from '../api';
import { AGENT_CATALOG, runtimeMeta } from '../utils';

const STRANDS = [
  'M-60 250C160 40 260 560 520 470S900 760 1180 640S1500 820 1700 700',
  'M-60 480C140 620 240 150 470 330S860 900 1130 800S1480 640 1700 860',
  'M-60 700C120 520 300 860 520 690S920 640 1160 860S1520 760 1700 600',
  'M-60 90C120 330 220 20 380 210S620 900 960 850S1420 900 1700 760',
];

/** Still threads in the colors of the project's agents. They give the glass something to bend. */
export function Weave({ runtimes }: { runtimes: string[] }) {
  const colors = [...new Set(runtimes)].map((r) => runtimeMeta(r).color);
  const palette = colors.length ? colors : AGENT_CATALOG.slice(0, 3).map((a) => a.color);
  return (
    <svg class="weave" viewBox="0 0 1600 1000" preserveAspectRatio="xMidYMid slice" fill="none" aria-hidden="true">
      {STRANDS.map((d, i) => (
        <path key={d} d={d} stroke={palette[i % palette.length]} stroke-width={i % 2 ? 46 : 64} stroke-linecap="round" />
      ))}
    </svg>
  );
}

/** The picture somebody chose for their account, or the threads. */
export function Background({ version, runtimes }: { version?: string; runtimes: string[] }) {
  const [failed, setFailed] = useState('');
  if (!version || failed === version) return <Weave runtimes={runtimes} />;
  return <img class="own-picture" src={api.backgroundUrl(version)} alt="" onError={() => setFailed(version)} />;
}
