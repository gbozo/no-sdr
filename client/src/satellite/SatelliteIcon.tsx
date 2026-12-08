// ============================================================
// node-sdr — satellite glyph
// ============================================================
// Small vector satellite icons used in the catalogue list and sky plot.

import { Component } from 'solid-js';

export type SatelliteIconKind = 'iss' | 'weather' | 'amateur' | 'generic';

export function satelliteIconKind(
  name: string,
  norad: number,
  amateur = false,
): SatelliteIconKind {
  const lower = name.toLowerCase();
  if (norad === 25544 || /\biss\b|zarya|international space station/.test(lower)) return 'iss';
  if (/\b(noaa|meteor|goes|weather|fy-|fengyun|suomi|npp|jpss|dmc|sarsat)\b/.test(lower)) return 'weather';
  if (amateur) return 'amateur';
  return 'generic';
}

interface Props {
  kind?: SatelliteIconKind;
  size?: number;
  class?: string;
}

const SatelliteIcon: Component<Props> = (props) => {
  const size = () => props.size ?? 20;
  const kind = () => props.kind ?? 'generic';

  return (
    <svg
      width={size()}
      height={size()}
      viewBox="0 0 64 64"
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={props.class}
      aria-hidden="true"
      style={{ filter: 'drop-shadow(0 0 4px currentColor)' }}
    >
      {kind() === 'iss' ? (
        <g>
          <rect x="27" y="27" width="10" height="10" rx="2" fill="currentColor" fill-opacity=".16" />
          <path d="M27 32h-9M37 32h9M32 27v-7M32 37v7" />
          <rect x="4" y="27" width="14" height="10" rx="1.5" fill="currentColor" fill-opacity=".12" />
          <rect x="46" y="27" width="14" height="10" rx="1.5" fill="currentColor" fill-opacity=".12" />
          <path d="M8 30v4M12 30v4M16 30v4M48 30v4M52 30v4M56 30v4" opacity=".7" />
          <path d="M22 32h-4M42 32h4M32 20v-4M30 16h4" />
          <circle cx="32" cy="32" r="2.5" fill="currentColor" stroke="none" />
        </g>
      ) : kind() === 'weather' ? (
        <g>
          <rect x="14" y="20" width="36" height="24" rx="3" fill="currentColor" fill-opacity=".12" />
          <circle cx="32" cy="32" r="6" fill="currentColor" fill-opacity=".2" />
          <path d="M32 26v12M26 32h12" opacity=".8" />
          <path d="M14 26H6M14 38H6M50 26h8M50 38h8" opacity=".65" />
          <path d="M20 44l-4 6h32l-4-6" />
          <circle cx="24" cy="27" r="1.4" fill="currentColor" stroke="none" />
          <circle cx="40" cy="37" r="1.4" fill="currentColor" stroke="none" />
        </g>
      ) : kind() === 'amateur' ? (
        <g>
          <rect x="23" y="24" width="18" height="18" rx="3" fill="currentColor" fill-opacity=".15" />
          <path d="M23 29h18M23 37h18M32 24v18" opacity=".7" />
          <path d="M32 24V9M32 24l-7-13M32 24l7-13" />
          <circle cx="32" cy="8.5" r="2" fill="currentColor" stroke="none" />
          <path d="M23 42l-5 9M41 42l5 9" opacity=".8" />
        </g>
      ) : (
        <g>
          <rect x="24" y="23" width="16" height="18" rx="3" fill="currentColor" fill-opacity=".15" />
          <rect x="4" y="25" width="16" height="12" rx="1.5" fill="currentColor" fill-opacity=".12" />
          <rect x="44" y="25" width="16" height="12" rx="1.5" fill="currentColor" fill-opacity=".12" />
          <path d="M8 28v6M12 28v6M16 28v6M48 28v6M52 28v6M56 28v6" opacity=".65" />
          <path d="M20 31h-4M44 31h4M32 23v-7" />
          <ellipse cx="32" cy="13" rx="5" ry="2.6" fill="currentColor" fill-opacity=".2" />
          <path d="M27 13a5 5 0 0 1 10 0" />
          <circle cx="32" cy="32" r="2.6" fill="currentColor" stroke="none" />
        </g>
      )}
    </svg>
  );
};

export default SatelliteIcon;
