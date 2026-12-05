// ============================================================
// node-sdr — Side-panel layout
// ============================================================
// Movable panels can be reordered or dragged between the left and right
// sidebars. Receiver and Signal are fixed anchors at the top of their side.

import { createSignal } from 'solid-js';

export type PanelId =
  | 'receiver'
  | 'profile'
  | 'noiseReduction'
  | 'waterfall'
  | 'bookmarks'
  | 'satelliteTrack'
  | 'satellitePasses'
  | 'markers'
  | 'signal'
  | 'audio'
  | 'audioScope'
  | 'compression'
  | 'worldClocks'
  | 'gaiaWeather';

export type PanelSide = 'left' | 'right';

export interface PanelLayout {
  left: PanelId[];
  right: PanelId[];
}

export const PANEL_LABELS: Record<PanelId, string> = {
  receiver: 'Receiver',
  profile: 'Profile',
  noiseReduction: 'Noise Reduction',
  waterfall: 'Waterfall',
  bookmarks: 'Bookmarks',
  satelliteTrack: 'Satellite Lock',
  satellitePasses: 'Satellite Passes',
  markers: 'Markers',
  signal: 'Signal',
  audio: 'Audio',
  audioScope: 'Audio Scope',
  compression: 'Compression',
  worldClocks: 'World Clocks',
  gaiaWeather: 'Gaia Weather',
};

const FIXED_SIDE: Partial<Record<PanelId, PanelSide>> = {
  receiver: 'left',
  signal: 'right',
};

const DEFAULT_SIDE: Record<PanelId, PanelSide> = {
  receiver: 'left',
  profile: 'left',
  noiseReduction: 'left',
  waterfall: 'left',
  bookmarks: 'left',
  satelliteTrack: 'left',
  satellitePasses: 'left',
  markers: 'left',
  signal: 'right',
  audio: 'right',
  audioScope: 'right',
  compression: 'right',
  worldClocks: 'right',
  gaiaWeather: 'right',
};

const ALL_PANELS = Object.keys(PANEL_LABELS) as PanelId[];
const MOVABLE = ALL_PANELS.filter((id) => !FIXED_SIDE[id]);
const STORAGE_KEY = 'node-sdr:panelLayout';

function defaults(): PanelLayout {
  return {
    left: ['receiver', 'profile', 'noiseReduction', 'waterfall', 'bookmarks', 'satelliteTrack', 'satellitePasses', 'markers'],
    right: ['signal', 'audio', 'audioScope', 'compression', 'worldClocks', 'gaiaWeather'],
  };
}

/** Keep fixed anchors first, drop unknown/duplicate ids, and restore any
 *  movable panel missing from a saved layout. */
function normalize(raw: unknown): PanelLayout {
  const out: PanelLayout = { left: ['receiver'], right: ['signal'] };
  const seen = new Set<PanelId>(['receiver', 'signal']);

  const add = (side: PanelSide, id: unknown) => {
    if (typeof id !== 'string') return;
    const panel = id as PanelId;
    if (!MOVABLE.includes(panel) || seen.has(panel)) return;
    seen.add(panel);
    out[side].push(panel);
  };

  if (raw && typeof raw === 'object') {
    const data = raw as Partial<Record<PanelSide, unknown>>;
    if (Array.isArray(data.left)) for (const id of data.left) add('left', id);
    if (Array.isArray(data.right)) for (const id of data.right) add('right', id);
  }

  for (const id of MOVABLE) {
    if (seen.has(id)) continue;
    out[DEFAULT_SIDE[id]].push(id);
  }
  return out;
}

function load(): PanelLayout {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw ? normalize(JSON.parse(raw)) : defaults();
  } catch {
    return defaults();
  }
}

const [layout, setLayout] = createSignal<PanelLayout>(load());

function persist(next: PanelLayout): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    /* storage unavailable — keep the in-memory layout */
  }
}

export function usePanelLayout() {
  return layout;
}

export function isFixedPanel(id: PanelId): boolean {
  return !!FIXED_SIDE[id];
}

/** Move a movable panel to `side` at an index among that side's movable
 *  panels. The fixed anchor always stays first. */
export function movePanel(id: PanelId, side: PanelSide, index: number): void {
  if (!MOVABLE.includes(id)) return;

  setLayout((prev) => {
    const next: PanelLayout = {
      left: prev.left.filter((panel) => panel !== id),
      right: prev.right.filter((panel) => panel !== id),
    };
    const target = next[side];
    const at = Math.max(1, Math.min(target.length, index));
    target.splice(at, 0, id);
    persist(next);
    return next;
  });
}
