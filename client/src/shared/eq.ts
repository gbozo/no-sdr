// ============================================================
// node-sdr — Audio Equalizer Band Layout
// ============================================================

export type EqFilterType = 'lowshelf' | 'peaking' | 'highshelf';

export interface EqBandDef {
  readonly id: string;
  readonly label: string;
  readonly frequency: number;
  readonly type: EqFilterType;
  readonly q?: number;
}

export const EQ_GAIN_MIN = -12;
export const EQ_GAIN_MAX = 12;

/**
 * Ten-band broadcast/communications EQ. The original five bands
 * (80, 500, 1.5k, 4k, 12k) keep their positions so saved settings
 * can be migrated without changing the familiar curve.
 */
export const EQ_BANDS: readonly EqBandDef[] = [
  { id: '31', label: '31', frequency: 31, type: 'lowshelf' },
  { id: '80', label: '80', frequency: 80, type: 'peaking', q: 1.0 },
  { id: '250', label: '250', frequency: 250, type: 'peaking', q: 1.0 },
  { id: '500', label: '500', frequency: 500, type: 'peaking', q: 1.0 },
  { id: '1k', label: '1K', frequency: 1000, type: 'peaking', q: 1.0 },
  { id: '1.5k', label: '1.5K', frequency: 1500, type: 'peaking', q: 1.0 },
  { id: '2.5k', label: '2.5K', frequency: 2500, type: 'peaking', q: 1.0 },
  { id: '4k', label: '4K', frequency: 4000, type: 'peaking', q: 1.0 },
  { id: '8k', label: '8K', frequency: 8000, type: 'peaking', q: 1.0 },
  { id: '12k', label: '12K', frequency: 12000, type: 'highshelf' },
];

export function clampEqGain(dB: number): number {
  return Math.max(EQ_GAIN_MIN, Math.min(EQ_GAIN_MAX, dB));
}

export function defaultEqGains(): number[] {
  return EQ_BANDS.map(() => 0);
}

export function normalizeEqGains(value: unknown): number[] {
  const source = Array.isArray(value) ? value : [];
  return EQ_BANDS.map((_, index) => {
    const gain = Number(source[index]);
    return Number.isFinite(gain) ? clampEqGain(gain) : 0;
  });
}
