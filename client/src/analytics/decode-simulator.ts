// ============================================================
// node-sdr — decode globe simulator
// ============================================================
// Development aid: emits a small burst of synthetic decodes at random
// locations every few seconds. It never touches the server, analytics DB or
// decoder store; it only feeds the globe's live arc path.

export interface SimulatedDecode {
  id: number;
  mode: string;
  callsign: string;
  lat: number;
  lon: number;
}

const MODES = [
  'ft8', 'ft4', 'ft2', 'js8', 'wspr', 'acars', 'ais', 'aprs',
  'vdl2', 'rtty', 'sstv', 'navtex', 'ism',
];

const LETTERS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';

function randomInt(max: number): number {
  return Math.floor(Math.random() * max);
}

function randomCallsign(): string {
  let out = 'SIM';
  for (let i = 0; i < 3; i++) out += LETTERS[randomInt(LETTERS.length)];
  return out + randomInt(10);
}

export class DecodeSimulator {
  private timer: ReturnType<typeof setInterval> | null = null;
  private nextId = 1_000_000;

  constructor(
    private readonly emit: (rows: SimulatedDecode[]) => void,
    private readonly intervalMs = 5_000,
  ) {}

  get running(): boolean {
    return this.timer !== null;
  }

  start(): void {
    if (this.timer !== null) return;
    this.tick();
    this.timer = setInterval(() => this.tick(), this.intervalMs);
  }

  stop(): void {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  private tick(): void {
    const count = 3 + randomInt(3); // 3–5
    const modes = [...MODES];
    for (let i = modes.length - 1; i > 0; i--) {
      const j = randomInt(i + 1);
      [modes[i], modes[j]] = [modes[j], modes[i]];
    }

    const rows: SimulatedDecode[] = [];
    for (let i = 0; i < count; i++) {
      // Avoid the extreme poles, where the orthographic globe gets cramped.
      const lat = -65 + Math.random() * 130;
      const lon = -180 + Math.random() * 360;
      rows.push({
        id: this.nextId++,
        mode: modes[i],
        callsign: randomCallsign(),
        lat,
        lon,
      });
    }
    this.emit(rows);
  }
}
