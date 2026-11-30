// ============================================================
// World clocks — city list and zone helpers
// ============================================================
// Ported from ka9q_ubersdr (GPL-3.0) static/v2/src/lib/clocks.js.
// Zones are resolved with Intl so daylight saving needs no table.

export interface ClockCity {
  id: string;
  label: string;
  tz: string;
}

export const CLOCK_CITIES: ClockCity[] = [
  { id: 'utc', label: 'Zulu', tz: 'UTC' },

  { id: 'honolulu', label: 'Honolulu', tz: 'Pacific/Honolulu' },
  { id: 'anchorage', label: 'Anchorage', tz: 'America/Anchorage' },
  { id: 'losangeles', label: 'Los Angeles', tz: 'America/Los_Angeles' },
  { id: 'denver', label: 'Denver', tz: 'America/Denver' },
  { id: 'chicago', label: 'Chicago', tz: 'America/Chicago' },
  { id: 'newyork', label: 'New York', tz: 'America/New_York' },
  { id: 'toronto', label: 'Toronto', tz: 'America/Toronto' },
  { id: 'mexicocity', label: 'Mexico City', tz: 'America/Mexico_City' },
  { id: 'bogota', label: 'Bogotá', tz: 'America/Bogota' },
  { id: 'saopaulo', label: 'São Paulo', tz: 'America/Sao_Paulo' },
  { id: 'buenosaires', label: 'Buenos Aires', tz: 'America/Argentina/Buenos_Aires' },

  { id: 'reykjavik', label: 'Reykjavík', tz: 'Atlantic/Reykjavik' },
  { id: 'lisbon', label: 'Lisbon', tz: 'Europe/Lisbon' },
  { id: 'dublin', label: 'Dublin', tz: 'Europe/Dublin' },
  { id: 'london', label: 'London', tz: 'Europe/London' },
  { id: 'paris', label: 'Paris', tz: 'Europe/Paris' },
  { id: 'madrid', label: 'Madrid', tz: 'Europe/Madrid' },
  { id: 'berlin', label: 'Berlin', tz: 'Europe/Berlin' },
  { id: 'rome', label: 'Rome', tz: 'Europe/Rome' },
  { id: 'stockholm', label: 'Stockholm', tz: 'Europe/Stockholm' },
  { id: 'helsinki', label: 'Helsinki', tz: 'Europe/Helsinki' },
  { id: 'athens', label: 'Athens', tz: 'Europe/Athens' },
  { id: 'istanbul', label: 'Istanbul', tz: 'Europe/Istanbul' },
  { id: 'moscow', label: 'Moscow', tz: 'Europe/Moscow' },

  { id: 'lagos', label: 'Lagos', tz: 'Africa/Lagos' },
  { id: 'cairo', label: 'Cairo', tz: 'Africa/Cairo' },
  { id: 'nairobi', label: 'Nairobi', tz: 'Africa/Nairobi' },
  { id: 'johannesburg', label: 'Johannesburg', tz: 'Africa/Johannesburg' },

  { id: 'dubai', label: 'Dubai', tz: 'Asia/Dubai' },
  { id: 'karachi', label: 'Karachi', tz: 'Asia/Karachi' },
  { id: 'delhi', label: 'Delhi', tz: 'Asia/Kolkata' },
  { id: 'dhaka', label: 'Dhaka', tz: 'Asia/Dhaka' },
  { id: 'bangkok', label: 'Bangkok', tz: 'Asia/Bangkok' },
  { id: 'jakarta', label: 'Jakarta', tz: 'Asia/Jakarta' },
  { id: 'singapore', label: 'Singapore', tz: 'Asia/Singapore' },
  { id: 'hongkong', label: 'Hong Kong', tz: 'Asia/Hong_Kong' },
  { id: 'shanghai', label: 'Shanghai', tz: 'Asia/Shanghai' },
  { id: 'seoul', label: 'Seoul', tz: 'Asia/Seoul' },
  { id: 'tokyo', label: 'Tokyo', tz: 'Asia/Tokyo' },

  { id: 'perth', label: 'Perth', tz: 'Australia/Perth' },
  { id: 'sydney', label: 'Sydney', tz: 'Australia/Sydney' },
  { id: 'auckland', label: 'Auckland', tz: 'Pacific/Auckland' },
];

export const DEFAULT_CLOCKS = ['utc', 'losangeles', 'newyork', 'london', 'tokyo', 'sydney'];
export const MAX_CLOCKS = 12;

const CITY_KEY = 'node-sdr:worldClocks';
const MODE_KEY = 'node-sdr:worldClocksMode';

export function clockCity(id: string): ClockCity | null {
  return CLOCK_CITIES.find((c) => c.id === id) ?? null;
}

/** The chosen cities, as city records. Unknown ids are dropped. */
export function savedClocks(): ClockCity[] {
  let ids: string[] | null = null;
  try {
    const raw = JSON.parse(localStorage.getItem(CITY_KEY) ?? 'null');
    if (Array.isArray(raw)) ids = raw;
  } catch {
    /* ignore */
  }
  if (!ids) ids = DEFAULT_CLOCKS;

  const out: ClockCity[] = [];
  for (const id of ids) {
    const city = clockCity(id);
    if (city && !out.some((c) => c.id === city.id)) out.push(city);
    if (out.length >= MAX_CLOCKS) break;
  }
  return out;
}

export function saveClocks(ids: string[]): void {
  try {
    localStorage.setItem(CITY_KEY, JSON.stringify(ids.slice(0, MAX_CLOCKS)));
  } catch {
    /* private browsing — this session still works */
  }
}

export type ClockMode = 'analogue' | 'digital';

export function savedClockMode(): ClockMode {
  try {
    return localStorage.getItem(MODE_KEY) === 'digital' ? 'digital' : 'analogue';
  } catch {
    return 'analogue';
  }
}

export function saveClockMode(mode: ClockMode): void {
  try {
    localStorage.setItem(MODE_KEY, mode === 'digital' ? 'digital' : 'analogue');
  } catch {
    /* ignore */
  }
}

export interface ClockParts {
  hour: number;
  minute: number;
  second: number;
}

/** The wall clock in a zone, 24-hour. Null when the zone is unknown. */
export function zoneParts(tz: string, now: Date = new Date()): ClockParts | null {
  let parts: Intl.DateTimeFormatPart[];
  try {
    parts = new Intl.DateTimeFormat('en-GB', {
      timeZone: tz,
      hour12: false,
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    }).formatToParts(now);
  } catch {
    return null;
  }

  const out: ClockParts = { hour: 0, minute: 0, second: 0 };
  for (const p of parts) {
    if (p.type === 'hour') out.hour = parseInt(p.value, 10) % 24;
    else if (p.type === 'minute') out.minute = parseInt(p.value, 10);
    else if (p.type === 'second') out.second = parseInt(p.value, 10);
  }
  return out;
}

/** Same rule as the reference: 06:00–18:00 is daylight for the face tint. */
export function isDaylight(parts: ClockParts | null): boolean {
  return !!parts && parts.hour >= 6 && parts.hour < 18;
}

const pad = (n: number) => String(n).padStart(2, '0');

export function formatClock(parts: ClockParts | null, withSeconds: boolean): string {
  if (!parts) return '--:--';
  const hm = `${pad(parts.hour)}:${pad(parts.minute)}`;
  return withSeconds ? `${hm}:${pad(parts.second)}` : hm;
}

/** Hand angles in degrees clockwise from twelve. */
export function handAngles(parts: ClockParts | null): { hour: number; minute: number; second: number } {
  if (!parts) return { hour: 0, minute: 0, second: 0 };
  const second = (parts.second / 60) * 360;
  const minute = ((parts.minute + parts.second / 60) / 60) * 360;
  const hour = (((parts.hour % 12) + parts.minute / 60) / 12) * 360;
  return { hour, minute, second };
}
