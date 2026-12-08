// ============================================================
// node-sdr — planetary propagation globe
// ============================================================
// A neon orthographic globe with the station, day/night shading,
// greyline, KC2G MUF/foF2 contours, reporting ionosondes and the
// selected band's reach outline.

import { Component, onCleanup, onMount } from 'solid-js';
import { CONTINENT_RINGS } from '../analytics/continents.js';
import type {
  ContourLine,
  Ionosonde,
  LatLon,
  ReachOutline,
  StationInfo,
} from './propagation-model.js';

export interface PropagationGlobeProps {
  station: StationInfo;
  sun: LatLon;
  ionosondes: Ionosonde[];
  usedCodes: Set<string>;
  mufLines: ContourLine[];
  fof2Lines: ContourLine[];
  reach: ReachOutline | null;
  reachColor: string;
  selectedBand: string;
  showNight: boolean;
  showMuf: boolean;
  showFof2: boolean;
  showIono: boolean;
  showReach: boolean;
}

interface ScreenPoint {
  x: number;
  y: number;
  z: number;
  visible: boolean;
}

const DEG = Math.PI / 180;
const RAD = Math.PI / 180;
const MIN_ZOOM = 0.65;
const MAX_ZOOM = 2.5;

function normalizeAngle(value: number): number {
  while (value > Math.PI) value -= Math.PI * 2;
  while (value < -Math.PI) value += Math.PI * 2;
  return value;
}

function project(
  lat: number,
  lon: number,
  rotation: number,
  tilt: number,
  cx: number,
  cy: number,
  radius: number,
): ScreenPoint {
  const la = lat * RAD;
  const lo = lon * RAD + rotation;
  const cl = Math.cos(la);
  const x = cl * Math.sin(lo);
  const y = Math.sin(la);
  let z = cl * Math.cos(lo);
  const ct = Math.cos(tilt);
  const st = Math.sin(tilt);
  const y2 = y * ct - z * st;
  z = y * st + z * ct;
  return { x: cx + x * radius, y: cy - y2 * radius, z, visible: z >= 0 };
}

function terminatorPoints(sun: LatLon): LatLon[] {
  const a = Math.sin(sun.lat * RAD);
  const b = Math.cos(sun.lat * RAD);
  const points: LatLon[] = [];
  for (let lon = -180; lon <= 180; lon += 3) {
    const dlon = (lon - sun.lon) * RAD;
    const lat = Math.atan2(-b * Math.cos(dlon), a) * DEG;
    points.push({ lat, lon });
  }
  return points;
}

function contourColour(unit: 'muf' | 'fof2', level: number): string {
  const t = Math.max(0, Math.min(1, level / (unit === 'muf' ? 35 : 15)));
  if (unit === 'muf') {
    const hue = 184 + t * 58;
    return `hsla(${hue}, 100%, 68%, 0.78)`;
  }
  const hue = 300 + t * 34;
  return `hsla(${hue}, 100%, 68%, 0.65)`;
}

const PropagationGlobe: Component<PropagationGlobeProps> = (props) => {
  let canvasEl: HTMLCanvasElement | undefined;
  let ctx: CanvasRenderingContext2D | null = null;
  let raf = 0;
  let disposed = false;
  let w = 0;
  let h = 0;
  let dpr = 1;
  let rotation = -props.station.lon * RAD;
  let tilt = -0.18;
  let dragging = false;
  let zoom = 1;
  let pinchDistance = 0;
  const pointers = new Map<number, { x: number; y: number }>();
  let lastX = 0;
  let lastY = 0;
  let stars: Array<{ x: number; y: number; r: number; phase: number }> = [];
  let nightCanvas: HTMLCanvasElement | null = null;
  let nightCtx: CanvasRenderingContext2D | null = null;
  let nightImage: ImageData | null = null;
  let nightKey = '';

  const resize = () => {
    if (!canvasEl) return;
    const rect = canvasEl.getBoundingClientRect();
    dpr = window.devicePixelRatio || 1;
    w = Math.max(1, rect.width);
    h = Math.max(1, rect.height);
    canvasEl.width = Math.round(w * dpr);
    canvasEl.height = Math.round(h * dpr);
    ctx = canvasEl.getContext('2d');
    ctx?.setTransform(dpr, 0, 0, dpr, 0, 0);
    stars = [];
    const count = Math.round((w * h) / 12_000);
    for (let i = 0; i < count; i++) {
      stars.push({
        x: Math.random() * w,
        y: Math.random() * h,
        r: Math.random() < 0.88 ? 0.5 : 1.05,
        phase: Math.random() * Math.PI * 2,
      });
    }
  };

  const draw = (now: number) => {
    if (disposed || !ctx) return;
    const c = ctx;
    const cx = w / 2;
    const cy = h * 0.5;
    const radius = Math.min(w * 0.35, h * 0.44) * zoom;

    c.clearRect(0, 0, w, h);
    c.save();

    const bg = c.createRadialGradient(cx, cy, 10, cx, cy, Math.max(w, h) * 0.66);
    bg.addColorStop(0, 'rgba(0, 18, 30, 0.64)');
    bg.addColorStop(0.62, 'rgba(2, 5, 12, 0.94)');
    bg.addColorStop(1, 'rgba(1, 2, 7, 1)');
    c.fillStyle = bg;
    c.fillRect(0, 0, w, h);

    for (const star of stars) {
      const twinkle = 0.4 + 0.3 * Math.sin(now * 0.001 + star.phase);
      c.fillStyle = `rgba(165, 230, 255, ${twinkle * 0.5})`;
      c.beginPath();
      c.arc(star.x, star.y, star.r, 0, Math.PI * 2);
      c.fill();
    }

    // Globe body and rim.
    c.save();
    c.shadowColor = 'rgba(0, 229, 255, 0.6)';
    c.shadowBlur = 22;
    c.beginPath();
    c.arc(cx, cy, radius, 0, Math.PI * 2);
    c.fillStyle = 'rgba(2, 10, 20, 0.9)';
    c.fill();
    c.strokeStyle = 'rgba(0, 229, 255, 0.72)';
    c.lineWidth = 1.2;
    c.stroke();
    c.restore();

    const rim = c.createRadialGradient(cx - radius * 0.24, cy - radius * 0.24, radius * 0.1, cx, cy, radius);
    rim.addColorStop(0, 'rgba(20, 80, 104, 0.16)');
    rim.addColorStop(0.72, 'rgba(0, 30, 52, 0.04)');
    rim.addColorStop(1, 'rgba(0, 0, 0, 0.4)');
    c.fillStyle = rim;
    c.beginPath();
    c.arc(cx, cy, radius - 1, 0, Math.PI * 2);
    c.fill();

    const clipGlobe = () => {
      c.beginPath();
      c.arc(cx, cy, radius, 0, Math.PI * 2);
      c.clip();
    };

    const segment = (a: ScreenPoint, b: ScreenPoint, color: string, width: number) => {
      if (!a.visible || !b.visible) return;
      c.strokeStyle = color;
      c.lineWidth = width;
      c.beginPath();
      c.moveTo(a.x, a.y);
      c.lineTo(b.x, b.y);
      c.stroke();
    };

    // Wireframe.
    c.save();
    c.lineWidth = 0.6;
    for (let lon = -180; lon < 180; lon += 15) {
      let previous: ScreenPoint | null = null;
      for (let lat = -90; lat <= 90; lat += 3) {
        const point = project(lat, lon, rotation, tilt, cx, cy, radius);
        if (previous) segment(previous, point, `rgba(0,229,255,${0.16 + 0.12 * Math.max(0, point.z)})`, 0.6);
        previous = point;
      }
    }
    for (let lat = -75; lat <= 75; lat += 15) {
      let previous: ScreenPoint | null = null;
      for (let lon = -180; lon <= 180; lon += 4) {
        const point = project(lat, lon, rotation, tilt, cx, cy, radius);
        if (previous) segment(previous, point, `rgba(0,229,255,${0.15 + 0.14 * Math.max(0, point.z)})`, 0.6);
        previous = point;
      }
    }
    c.restore();

    // Continents.
    c.save();
    c.lineJoin = 'round';
    c.lineCap = 'round';
    for (const ring of CONTINENT_RINGS) {
      if (ring.length < 2) continue;
      c.beginPath();
      let drawing = false;
      let previous = project(ring[0][1], ring[0][0], rotation, tilt, cx, cy, radius);
      for (let i = 1; i < ring.length; i++) {
        const point = project(ring[i][1], ring[i][0], rotation, tilt, cx, cy, radius);
        if (previous.visible && point.visible) {
          if (!drawing) { c.moveTo(previous.x, previous.y); drawing = true; }
          c.lineTo(point.x, point.y);
        } else {
          drawing = false;
        }
        previous = point;
      }
      c.strokeStyle = 'rgba(0, 229, 255, 0.08)';
      c.lineWidth = 2.8;
      c.stroke();
      c.strokeStyle = 'rgba(105, 245, 255, 0.52)';
      c.lineWidth = 0.85;
      c.stroke();
    }
    c.restore();

    // Day/night: a per-pixel spherical mask, so the dark hemisphere stays
    // anchored to the Earth while the globe rotates. Clipped to the disc.
    if (props.showNight) {
      const sunPoint = project(props.sun.lat, props.sun.lon, rotation, tilt, cx, cy, radius);
      const res = Math.max(32, Math.ceil(radius));
      if (!nightCanvas) {
        nightCanvas = document.createElement('canvas');
        nightCtx = nightCanvas.getContext('2d');
      }
      if (nightCanvas.width !== res || nightCanvas.height !== res) {
        nightCanvas.width = res;
        nightCanvas.height = res;
        nightCtx = nightCanvas.getContext('2d');
        nightImage = nightCtx?.createImageData(res, res) ?? null;
        nightKey = '';
      }

      const key = `${rotation.toFixed(5)}|${tilt.toFixed(5)}|${props.sun.lat.toFixed(4)}|${props.sun.lon.toFixed(4)}|${res}`;
      if (key !== nightKey && nightCtx && nightImage) {
        nightKey = key;
        const data = nightImage.data;
        data.fill(0);
        const sx = (sunPoint.x - cx) / radius;
        const sy = (cy - sunPoint.y) / radius;
        const sz = sunPoint.z;
        for (let y = 0; y < res; y++) {
          const v = 1 - ((y + 0.5) / res) * 2;
          for (let x = 0; x < res; x++) {
            const u = ((x + 0.5) / res) * 2 - 1;
            const r2 = u * u + v * v;
            if (r2 > 1) continue;
            const z = Math.sqrt(1 - r2);
            const dot = u * sx + v * sy + z * sz;
            // Soft terminator around dot = 0.
            const night = Math.max(0, Math.min(1, (0.02 - dot) / 0.12));
            if (night <= 0) continue;
            const index = (y * res + x) * 4;
            data[index]     = 2;
            data[index + 1] = 6;
            data[index + 2] = 14;
            data[index + 3] = Math.round(0.82 * night * 255);
          }
        }
        nightCtx.putImageData(nightImage, 0, 0);
      }

      if (nightCanvas) {
        c.save();
        clipGlobe();
        c.drawImage(nightCanvas, cx - radius, cy - radius, radius * 2, radius * 2);
        c.restore();
      }

      c.save();
      clipGlobe();
      c.strokeStyle = 'rgba(255, 183, 0, 0.55)';
      c.lineWidth = 1;
      c.setLineDash([4, 4]);
      c.beginPath();
      let previous: ScreenPoint | null = null;
      for (const p of terminatorPoints(props.sun)) {
        const point = project(p.lat, p.lon, rotation, tilt, cx, cy, radius);
        if (previous?.visible && point.visible) {
          c.moveTo(previous.x, previous.y);
          c.lineTo(point.x, point.y);
        }
        previous = point;
      }
      c.stroke();
      c.setLineDash([]);
      c.restore();

      if (sunPoint.visible) {
        const pulse = 0.5 + 0.5 * Math.sin(now * 0.002);
        c.save();
        c.shadowColor = 'rgba(255, 183, 0, 0.9)';
        c.shadowBlur = 16;
        c.fillStyle = 'rgba(255, 220, 100, 0.95)';
        c.beginPath();
        c.arc(sunPoint.x, sunPoint.y, 3.4, 0, Math.PI * 2);
        c.fill();
        c.strokeStyle = `rgba(255, 183, 0, ${0.3 + pulse * 0.35})`;
        c.lineWidth = 1;
        c.beginPath();
        c.arc(sunPoint.x, sunPoint.y, 7 + pulse * 4, 0, Math.PI * 2);
        c.stroke();
        c.restore();
      }
    }

    const drawContours = (lines: ContourLine[], unit: 'muf' | 'fof2') => {
      c.save();
      c.lineCap = 'round';
      c.lineJoin = 'round';
      for (const line of lines) {
        const color = contourColour(unit, line.level);
        c.strokeStyle = color;
        c.lineWidth = unit === 'muf' ? 1.15 : 0.95;
        c.shadowColor = unit === 'muf' ? 'rgba(0,229,255,0.5)' : 'rgba(255,43,214,0.45)';
        c.shadowBlur = 4;
        c.beginPath();
        let drawing = false;
        let previous = project(line.points[0][1], line.points[0][0], rotation, tilt, cx, cy, radius);
        for (let i = 1; i < line.points.length; i++) {
          const point = project(line.points[i][1], line.points[i][0], rotation, tilt, cx, cy, radius);
          if (previous.visible && point.visible) {
            if (!drawing) { c.moveTo(previous.x, previous.y); drawing = true; }
            c.lineTo(point.x, point.y);
          } else {
            drawing = false;
          }
          previous = point;
        }
        c.stroke();
      }
      c.restore();
    };

    if (props.showMuf) drawContours(props.mufLines, 'muf');
    if (props.showFof2) drawContours(props.fof2Lines, 'fof2');

    // Ionosondes: green reporting sites, bright cyan for the ones used here.
    if (props.showIono) {
      for (const s of props.ionosondes) {
        if (!s.fresh) continue;
        const p = project(s.lat, s.lon, rotation, tilt, cx, cy, radius);
        if (!p.visible) continue;
        const used = props.usedCodes.has(s.code);
        c.save();
        c.fillStyle = used ? '#00e5ff' : 'rgba(0, 255, 122, 0.7)';
        c.shadowColor = used ? 'rgba(0,229,255,0.9)' : 'rgba(0,255,122,0.6)';
        c.shadowBlur = used ? 10 : 4;
        c.beginPath();
        c.arc(p.x, p.y, used ? 3.2 : 2.2, 0, Math.PI * 2);
        c.fill();
        c.restore();
      }
    }

    // Band reach outline around the station: dashed skip edge, solid outer.
    if (props.showReach && props.reach?.open) {
      c.save();
      c.lineCap = 'round';
      c.lineJoin = 'round';
      const drawParts = (parts: LatLon[][], dashed: boolean) => {
        c.setLineDash(dashed ? [4, 4] : []);
        c.strokeStyle = props.reachColor;
        c.lineWidth = dashed ? 1.1 : 1.8;
        c.shadowColor = props.reachColor;
        c.shadowBlur = dashed ? 3 : 8;
        for (const part of parts) {
          c.beginPath();
          let drawing = false;
          let previous = project(part[0].lat, part[0].lon, rotation, tilt, cx, cy, radius);
          for (let i = 1; i < part.length; i++) {
            const point = project(part[i].lat, part[i].lon, rotation, tilt, cx, cy, radius);
            if (previous.visible && point.visible) {
              if (!drawing) { c.moveTo(previous.x, previous.y); drawing = true; }
              c.lineTo(point.x, point.y);
            } else {
              drawing = false;
            }
            previous = point;
          }
          c.stroke();
        }
      };
      drawParts(props.reach.inner, true);
      drawParts(props.reach.outer, false);
      c.restore();
    }

    // Station marker.
    const station = project(props.station.lat, props.station.lon, rotation, tilt, cx, cy, radius);
    if (station.visible) {
      const pulse = 0.5 + 0.5 * Math.sin(now * 0.004);
      c.save();
      c.shadowColor = 'rgba(0, 229, 255, 0.95)';
      c.shadowBlur = 16;
      c.fillStyle = '#ffffff';
      c.beginPath();
      c.arc(station.x, station.y, 3.6, 0, Math.PI * 2);
      c.fill();
      c.strokeStyle = `rgba(0, 229, 255, ${0.3 + pulse * 0.35})`;
      c.lineWidth = 1.2;
      c.beginPath();
      c.arc(station.x, station.y, 9 + pulse * 5, 0, Math.PI * 2);
      c.stroke();
      c.restore();
    }

    c.restore();
    raf = requestAnimationFrame(draw);
  };

  onMount(() => {
    if (!canvasEl) return;
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(canvasEl);
    canvasEl.addEventListener('wheel', onWheel, { passive: false });
    raf = requestAnimationFrame(draw);
    onCleanup(() => {
      observer.disconnect();
      canvasEl?.removeEventListener('wheel', onWheel);
    });
  });

  onCleanup(() => {
    disposed = true;
    cancelAnimationFrame(raf);
  });

  const pointerDistance = (): number => {
    const points = [...pointers.values()];
    if (points.length < 2) return 0;
    return Math.hypot(points[1].x - points[0].x, points[1].y - points[0].y);
  };

  const applyZoom = (value: number) => {
    zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, value));
  };

  const onPointerDown = (event: PointerEvent) => {
    if (!canvasEl) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (pointers.size === 1) {
      dragging = true;
      lastX = event.clientX;
      lastY = event.clientY;
      pinchDistance = 0;
    } else if (pointers.size === 2) {
      dragging = false;
      pinchDistance = pointerDistance();
    }
    try {
      canvasEl.setPointerCapture(event.pointerId);
    } catch {
      /* synthetic/unsupported pointer */
    }
    event.preventDefault();
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!canvasEl || !pointers.has(event.pointerId)) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });

    if (pointers.size >= 2) {
      const distance = pointerDistance();
      if (pinchDistance > 0 && distance > 0) {
        applyZoom(zoom * (distance / pinchDistance));
      }
      pinchDistance = distance;
      event.preventDefault();
      return;
    }

    if (!dragging) return;
    const dx = event.clientX - lastX;
    const dy = event.clientY - lastY;
    lastX = event.clientX;
    lastY = event.clientY;
    rotation = normalizeAngle(rotation + dx * 0.006);
    tilt = Math.max(-1.1, Math.min(1.1, tilt + dy * 0.0025));
    event.preventDefault();
  };

  const releasePointer = (event: PointerEvent) => {
    if (canvasEl?.hasPointerCapture(event.pointerId)) {
      canvasEl.releasePointerCapture(event.pointerId);
    }
  };

  const onPointerUp = (event: PointerEvent) => {
    pointers.delete(event.pointerId);
    releasePointer(event);
    if (pointers.size === 0) {
      dragging = false;
      pinchDistance = 0;
    } else if (pointers.size === 1) {
      const point = [...pointers.values()][0];
      dragging = true;
      lastX = point.x;
      lastY = point.y;
      pinchDistance = 0;
    }
  };

  const onPointerCancel = (event: PointerEvent) => {
    pointers.delete(event.pointerId);
    releasePointer(event);
    dragging = false;
    pinchDistance = 0;
  };

  const onWheel = (event: WheelEvent) => {
    event.preventDefault();
    applyZoom(zoom * Math.exp(-event.deltaY * 0.0012));
  };

  return (
    <div class="relative w-full h-[430px] sm:h-[520px] overflow-hidden rounded-sm border border-cyan/20 bg-black">
      <canvas
        ref={canvasEl}
        class="absolute inset-0 w-full h-full touch-none cursor-grab active:cursor-grabbing"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
      />
      <div class="absolute left-2.5 top-2 text-[10px] font-mono uppercase tracking-[0.18em] text-cyan/80 pointer-events-none">
        Planetary propagation
      </div>
      <div class="absolute left-2.5 bottom-2 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        drag / one finger to rotate · wheel / pinch to zoom
      </div>
      <div class="absolute right-2.5 top-2 text-[8px] font-mono uppercase tracking-wider text-text-dim pointer-events-none">
        {props.selectedBand} reach
      </div>
    </div>
  );
};

export default PropagationGlobe;
