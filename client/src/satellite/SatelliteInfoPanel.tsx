// ============================================================
// node-sdr — selected satellite mission brief
// ============================================================

import { Component, Show, createEffect, createSignal } from 'solid-js';
import type { SatelliteInfo, SatelliteTransmitter } from '~/shared';

interface Props {
  sat: SatelliteInfo;
  txs: SatelliteTransmitter[];
  amateur: boolean;
}

function clean(value: string | null | undefined): string {
  const text = value?.trim();
  if (!text || /^(none|null|undefined|n\/a|-)$/i.test(text)) return '—';
  return text;
}

function formatDate(value: string | null | undefined): string {
  if (!value) return '—';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleDateString([], { year: 'numeric', month: 'short', day: 'numeric' });
}

function purposeOf(sat: SatelliteInfo, txs: SatelliteTransmitter[], amateur: boolean): string {
  const lower = sat.name.toLowerCase();
  if (sat.norad === 25544 || /\biss\b|zarya/.test(lower)) {
    return 'Crewed space station / amateur radio';
  }
  if (/\b(noaa|meteor|goes|weather|fy-|fengyun|suomi|npp|jpss|dmc|sarsat)\b/.test(lower)) {
    return 'Weather / Earth observation';
  }
  const modes = txs.map((tx) => (tx.mode ?? '').toLowerCase()).join(' ');
  if (/\bais\b/.test(modes)) return 'Maritime tracking';
  if (/\baprs\b/.test(modes)) return 'Amateur packet / APRS';
  if (/\bads-?b\b/.test(modes)) return 'Aviation surveillance';
  if (amateur) return 'Amateur radio / CubeSat';
  if (sat.telemetries?.length) return 'Technology demonstration / telemetry';
  return 'Radio payload / small satellite';
}

const SatelliteInfoPanel: Component<Props> = (props) => {
  const [imageFailed, setImageFailed] = createSignal(false);
  createEffect(() => {
    void props.sat.norad;
    setImageFailed(false);
  });

  const purpose = () => purposeOf(props.sat, props.txs, props.amateur);
  const launch = () => formatDate(props.sat.launched);
  const updated = () => formatDate(props.sat.updated);
  const operator = () => clean(props.sat.operator);
  const country = () => clean(props.sat.countries);
  const status = () => clean(props.sat.status);
  const alsoKnown = () => clean(props.sat.names);

  const brief = () => {
    const s = props.sat;
    const launched = s.launched
      ? `was launched on ${launch()}`
      : 'has no launch date in the catalogue';
    const operated = operator() !== '—' ? ` and is operated by ${operator()}` : '';
    const also = alsoKnown() !== '—' ? ` Also catalogued as ${alsoKnown()}.` : '';
    const tx = props.txs.length
      ? ` ${props.txs.length} active transmitter schedule${props.txs.length === 1 ? '' : 's'} are listed in SatNOGS.`
      : '';
    return `${s.name} ${launched}${operated}. It is a ${purpose().toLowerCase()} mission, currently catalogued as ${status()}.${also}${tx}`;
  };

  return (
    <div class="sdr-panel p-3">
      <div class="flex items-center justify-between mb-2">
        <div class="text-[10px] uppercase tracking-wider text-text-secondary">Mission brief</div>
        <span class="text-[8px] uppercase tracking-wider text-text-dim">SatNOGS catalogue</span>
      </div>

      <Show when={props.sat.image?.trim() && !imageFailed()}>
        <div class="aspect-[16/9] w-full overflow-hidden rounded-sm border border-cyan/20 bg-sdr-base/60">
          <img
            src={props.sat.image!.trim()}
            alt={props.sat.name}
            class="w-full h-full object-cover"
            loading="lazy"
            referrerpolicy="no-referrer"
            onError={() => setImageFailed(true)}
          />
        </div>
      </Show>

      <p class={`text-[9px] leading-relaxed text-text-secondary ${props.sat.image?.trim() && !imageFailed() ? 'mt-2' : ''}`}>{brief()}</p>

      <dl class="mt-2 grid grid-cols-[5.5rem_minmax(0,1fr)] gap-x-2 gap-y-1 text-[9px]">
        <dt class="text-text-dim uppercase tracking-wider">Purpose</dt>
        <dd class="text-text-secondary">{purpose()}</dd>
        <dt class="text-text-dim uppercase tracking-wider">Launched</dt>
        <dd class="text-text-secondary">{launch()}</dd>
        <dt class="text-text-dim uppercase tracking-wider">Operator</dt>
        <dd class="text-text-secondary truncate" title={operator()}>{operator()}</dd>
        <dt class="text-text-dim uppercase tracking-wider">Country</dt>
        <dd class="text-text-secondary truncate" title={country()}>{country()}</dd>
        <dt class="text-text-dim uppercase tracking-wider">Status</dt>
        <dd class="text-text-secondary">{status()}</dd>
        <dt class="text-text-dim uppercase tracking-wider">NORAD</dt>
        <dd class="text-text-secondary">{props.sat.norad}</dd>
        <dt class="text-text-dim uppercase tracking-wider">Updated</dt>
        <dd class="text-text-secondary">{updated()}</dd>
        <Show when={alsoKnown() !== '—'}>
          <dt class="text-text-dim uppercase tracking-wider">Also known</dt>
          <dd class="text-text-secondary" title={alsoKnown()}>{alsoKnown()}</dd>
        </Show>
      </dl>
    </div>
  );
};

export default SatelliteInfoPanel;
