// ============================================================
// node-sdr — satellite sky plot (azimuth / elevation)
// ============================================================

import { Component, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import type { SatelliteLiveState, SatellitePass } from '~/shared';
import type { PassTrackPoint } from './satellite-tracking.js';

interface Props {
  live: SatelliteLiveState | null;
  pass: SatellitePass | null;
  track: PassTrackPoint[];
  name: string;
}

const RAD = Math.PI / 180;

const SatelliteSkyPlot: Component<Props> = (props) => {
  let canvasRef: HTMLCanvasElement | undefined;
  const [size, setSize] = createSignal({ w: 1, h: 1 });

  const resize = () => {
    if (!canvasRef) return;
    const rect = canvasRef.getBoundingClientRect();
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    canvasRef.width = Math.max(1, Math.round(rect.width * dpr));
    canvasRef.height = Math.max(1, Math.round(rect.height * dpr));
    const ctx = canvasRef.getContext('2d');
    ctx?.setTransform(dpr, 0, 0, dpr, 0, 0);
    setSize({ w: rect.width, h: rect.height });
  };

  onMount(() => {
    if (!canvasRef) return;
    const observer = new ResizeObserver(resize);
    observer.observe(canvasRef);
    resize();
    onCleanup(() => observer.disconnect());
  });

  const point = (azDeg: number, elDeg: number, cx: number, cy: number, radius: number) => {
    const el = Math.max(0, Math.min(90, elDeg));
    const r = (90 - el) / 90 * radius;
    const az = azDeg * RAD;
    return { x: cx + Math.sin(az) * r, y: cy - Math.cos(az) * r };
  };

  createEffect(() => {
    const canvas = canvasRef;
    const dims = size();
    if (!canvas || dims.w < 2 || dims.h < 2) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const { w, h } = dims;
    const cx = w / 2;
    const cy = h / 2;
    const radius = Math.max(24, Math.min(w, h) * 0.41);

    ctx.clearRect(0, 0, w, h);
    const bg = ctx.createRadialGradient(cx, cy, 4, cx, cy, Math.max(w, h) * 0.55);
    bg.addColorStop(0, 'rgba(0, 30, 42, 0.68)');
    bg.addColorStop(0.65, 'rgba(3, 8, 17, 0.92)');
    bg.addColorStop(1, 'rgba(1, 3, 8, 1)');
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, w, h);

    // Elevation rings and cardinal axes.
    ctx.lineWidth = 1;
    for (const el of [0, 30, 60]) {
      const r = (90 - el) / 90 * radius;
      ctx.strokeStyle = el === 0 ? 'rgba(0,229,255,0.48)' : 'rgba(0,229,255,0.18)';
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.stroke();
      if (el > 0) {
        ctx.fillStyle = 'rgba(160,220,230,0.38)';
        ctx.font = '8px ui-monospace, monospace';
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        ctx.fillText(`${el}°`, cx + 3, cy - r);
      }
    }
    ctx.strokeStyle = 'rgba(0,229,255,0.12)';
    ctx.beginPath();
    ctx.moveTo(cx - radius, cy); ctx.lineTo(cx + radius, cy);
    ctx.moveTo(cx, cy - radius); ctx.lineTo(cx, cy + radius);
    ctx.stroke();

    ctx.font = '700 9px ui-monospace, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillStyle = 'rgba(220,250,255,0.78)';
    ctx.fillText('N', cx, cy - radius - 9);
    ctx.fillText('S', cx, cy + radius + 9);
    ctx.fillText('E', cx + radius + 10, cy);
    ctx.fillText('W', cx - radius - 10, cy);

    // Selected pass track.
    if (props.track.length > 1) {
      ctx.lineWidth = 2;
      ctx.strokeStyle = 'rgba(255,43,214,0.7)';
      ctx.beginPath();
      let started = false;
      for (const p of props.track) {
        if (p.elevation < 0) { started = false; continue; }
        const q = point(p.azimuth, p.elevation, cx, cy, radius);
        if (!started) { ctx.moveTo(q.x, q.y); started = true; }
        else ctx.lineTo(q.x, q.y);
      }
      ctx.stroke();

      // AOS / LOS dots, annotated with the slant range at each horizon point.
      const drawEndpoint = (
        p: PassTrackPoint | undefined,
        label: string,
        color: string,
        r: number,
      ) => {
        if (!p || p.elevation < 0) return;
        const q = point(p.azimuth, p.elevation, cx, cy, radius);
        ctx.fillStyle = color;
        ctx.beginPath();
        ctx.arc(q.x, q.y, r, 0, Math.PI * 2);
        ctx.fill();

        const clock = new Date(p.ms).toLocaleTimeString([], {
          hour: '2-digit',
          minute: '2-digit',
          second: '2-digit',
          hour12: false,
        });
        const lines = [
          `${label} ${clock} local`,
          `${p.azimuth.toFixed(0)}°/${p.elevation.toFixed(0)}° · ${Math.round(p.rangeKm).toLocaleString()} km`,
        ];
        const vx = cx - q.x;
        const vy = cy - q.y;
        const len = Math.hypot(vx, vy) || 1;
        const lx = q.x + (vx / len) * 9;
        const ly = q.y + (vy / len) * 9;
        ctx.font = '700 8px ui-monospace, monospace';
        ctx.textAlign = vx >= 0 ? 'left' : 'right';
        ctx.textBaseline = 'middle';
        ctx.fillStyle = color;
        lines.forEach((line, index) => {
          ctx.fillText(line, lx, ly + (index - (lines.length - 1) / 2) * 10);
        });
      };
      drawEndpoint(props.track[0], 'AOS', 'rgba(0,229,255,0.95)', 3);
      drawEndpoint(
        props.track[props.track.length - 1],
        'LOS',
        'rgba(255,120,220,0.95)',
        3,
      );
    }

    // Current satellite.
    if (props.live) {
      const q = point(props.live.azimuth, props.live.elevation, cx, cy, radius);
      const above = props.live.elevation > 0;
      ctx.save();
      ctx.shadowColor = above ? 'rgba(0,229,255,0.95)' : 'rgba(255,43,214,0.65)';
      ctx.shadowBlur = 12;
      ctx.fillStyle = above ? '#00e5ff' : '#ff2bd6';
      ctx.beginPath();
      ctx.arc(q.x, q.y, 4.5, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = 'rgba(255,255,255,0.95)';
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.restore();
      ctx.fillStyle = 'rgba(220,250,255,0.85)';
      ctx.font = '700 8px ui-monospace, monospace';
      ctx.textAlign = 'left';
      ctx.fillText(`${props.name}  ${props.live.elevation.toFixed(0)}°`, q.x + 8, q.y - 7);
    } else {
      ctx.fillStyle = 'rgba(160,190,200,0.5)';
      ctx.font = '9px ui-monospace, monospace';
      ctx.textAlign = 'center';
      ctx.fillText('no fix', cx, cy);
    }

    // Horizon caption.
    ctx.fillStyle = 'rgba(120,180,190,0.45)';
    ctx.font = '8px ui-monospace, monospace';
    ctx.textAlign = 'left';
    ctx.fillText('SKY · AZ / EL', 7, h - 8);
  });

  return (
    <canvas
      ref={canvasRef}
      class="w-full h-full block"
      aria-label="Satellite azimuth and elevation sky plot"
    />
  );
};

export default SatelliteSkyPlot;
