// ============================================================
// Dongle pictograms
// ============================================================
// Inline SVG device illustrations. They are intentionally vector-only: crisp
// at sidebar size, no network fetches, and they follow the admin theme.

import { Component, Match, Switch, type JSX } from 'solid-js';

export interface DongleIconProps {
  type?: string;
  size?: number;
  class?: string;
}

type DeviceKind =
  | 'rtl'
  | 'hackrf'
  | 'airspy'
  | 'airspyhf'
  | 'hydrasdr'
  | 'elad'
  | 'rx888'
  | 'pluto'
  | 'sdrplay'
  | 'lime'
  | 'fobos'
  | 'demo'
  | 'generic';

const LABELS: Record<DeviceKind, string> = {
  rtl: 'RTL-SDR',
  hackrf: 'HackRF',
  airspy: 'Airspy',
  airspyhf: 'Airspy HF+',
  hydrasdr: 'HydraSDR',
  elad: 'ELAD',
  rx888: 'RX-888',
  pluto: 'PlutoSDR',
  sdrplay: 'SDRplay RSP',
  lime: 'LimeSDR',
  fobos: 'Fobos',
  demo: 'Demo SDR',
  generic: 'SDR receiver',
};

function deviceKind(type?: string): DeviceKind {
  switch ((type ?? '').trim().toLowerCase()) {
    case 'local':
    case 'rtl_tcp':
      return 'rtl';
    case 'hackrf':
      return 'hackrf';
    case 'airspy':
    case 'airspy_tcp':
      return 'airspy';
    case 'airspyhf':
    case 'hfp_tcp':
      return 'airspyhf';
    case 'hydrasdr':
      return 'hydrasdr';
    case 'elad':
      return 'elad';
    case 'rx888':
      return 'rx888';
    case 'pluto':
      return 'pluto';
    case 'sdrplay':
    case 'rsp_tcp':
      return 'sdrplay';
    case 'lime':
      return 'lime';
    case 'fobos':
      return 'fobos';
    case 'demo':
      return 'demo';
    default:
      return 'generic';
  }
}

const Shell: Component<{
  label: string;
  size: number;
  class?: string;
  children: JSX.Element;
}> = (props) => (
  <svg
    width={props.size}
    height={props.size}
    viewBox="0 0 64 64"
    class={props.class}
    role="img"
    aria-label={props.label}
    fill="none"
    xmlns="http://www.w3.org/2000/svg"
  >
    <title>{props.label}</title>
    {props.children}
  </svg>
);

const BoardText: Component<{ x?: number; y?: number; children: string }> = (props) => (
  <text
    x={props.x ?? 32}
    y={props.y ?? 56}
    text-anchor="middle"
    font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
    font-size="6.5"
    letter-spacing="0.7"
    fill="#7f93a8"
  >
    {props.children}
  </text>
);

/** RTL2832U USB stick: SMA at left, USB plug at right. */
const RtlIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.rtl} size={props.size} class={props.class}>
    <circle cx="7.5" cy="32" r="4.8" stroke="#c9a35f" stroke-width="1.6" fill="#0b1420" />
    <circle cx="7.5" cy="32" r="1.5" fill="#c9a35f" />
    <rect x="12" y="19" width="38" height="26" rx="4" fill="#101b29" stroke="#38516b" stroke-width="1.4" />
    <rect x="16" y="23" width="25" height="18" rx="2" fill="#0a121d" stroke="#223345" />
    <circle cx="21" cy="32" r="2.6" stroke="#8291a3" stroke-width="1.2" />
    <rect x="34" y="27" width="5.5" height="3.2" rx="0.8" fill="#22d3ee" opacity="0.9" />
    <rect x="34" y="33" width="5.5" height="3.2" rx="0.8" fill="#405167" />
    <rect x="50" y="25" width="9" height="14" rx="1.4" fill="#b98f4c" stroke="#775725" />
    <path d="M54 25v14M50 29h3M50 35h3" stroke="#775725" stroke-width="0.7" />
    <circle cx="16.5" cy="13.5" r="2.2" fill="#22d3ee" opacity="0.85" />
    <path d="M16.5 15.7v2.8" stroke="#22d3ee" stroke-width="1" />
    <BoardText>RTL-SDR</BoardText>
  </Shell>
);

/** HackRF One: green PCB, SMA, MCU and header. */
const HackRfIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.hackrf} size={props.size} class={props.class}>
    <rect x="5" y="16" width="49" height="32" rx="2.5" fill="#0d2922" stroke="#2d6a55" stroke-width="1.4" />
    <circle cx="7" cy="32" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="7" cy="32" r="1.3" fill="#c9a35f" />
    <rect x="17" y="23" width="15" height="15" rx="1.2" fill="#080f16" stroke="#405167" />
    <path d="M21 27h7v7h-7z" fill="#1e293b" />
    <rect x="36" y="21" width="11" height="7" rx="1" fill="#111c29" stroke="#405167" />
    <rect x="36" y="33" width="11" height="8" rx="1" fill="#111c29" stroke="#405167" />
    <ForPins />
    <rect x="54" y="25" width="7" height="14" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M57 25v14M54 30h2" stroke="#775725" stroke-width="0.7" />
    <circle cx="44" cy="19" r="1.6" fill="#22d3ee" />
    <BoardText>HACKRF</BoardText>
  </Shell>
);

const ForPins = () => (
  <>
    <path d="M21 16v4M26 16v4M31 16v4" stroke="#8aa0b5" stroke-width="1.2" />
    <path d="M12 49v3M17 49v3M22 49v3" stroke="#8aa0b5" stroke-width="1.2" />
  </>
);

/** Airspy aluminium receiver. */
const AirspyIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.airspy} size={props.size} class={props.class}>
    <rect x="7" y="20" width="46" height="24" rx="6" fill="#17212d" stroke="#4a6076" stroke-width="1.4" />
    <rect x="11" y="24" width="38" height="16" rx="3" fill="#0b1420" stroke="#26394c" />
    <circle cx="8" cy="32" r="4.2" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="53" y="26" width="7" height="12" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M56 26v12" stroke="#775725" stroke-width="0.7" />
    <circle cx="18" cy="32" r="1.8" fill="#22d3ee" />
    <path d="M23 30h15M23 34h9" stroke="#52677d" stroke-width="0.9" />
    <BoardText>AIRSPY</BoardText>
  </Shell>
);

/** Airspy HF+ compact receiver. */
const AirspyHfIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.airspyhf} size={props.size} class={props.class}>
    <rect x="11" y="20" width="42" height="24" rx="4" fill="#11202c" stroke="#3d7088" stroke-width="1.4" />
    <rect x="15" y="24" width="34" height="16" rx="2" fill="#08121c" stroke="#26506a" />
    <circle cx="11" cy="32" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="11" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="53" y="26" width="6" height="12" rx="1.2" fill="#b98f4c" stroke="#775725" />
    <path d="M55.5 26v12" stroke="#775725" stroke-width="0.7" />
    <path d="M21 32c2.5-5 5-5 7.5 0s5 5 7.5 0 5-5 7.5 0" stroke="#22d3ee" stroke-width="1.2" opacity="0.9" />
    <BoardText y={57}>HF+</BoardText>
  </Shell>
);

/** HydraSDR RFOne. */
const HydraIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.hydrasdr} size={props.size} class={props.class}>
    <rect x="8" y="19" width="44" height="27" rx="4" fill="#151f2d" stroke="#4d657d" stroke-width="1.4" />
    <rect x="12" y="23" width="36" height="19" rx="2" fill="#0a131f" stroke="#25374a" />
    <circle cx="8" cy="32" r="4.3" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="52" y="26" width="7" height="12" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M55.5 26v12" stroke="#775725" stroke-width="0.7" />
    <path d="M21 38c3-7 6-7 9 0s6 7 9 0 6-7 9 0" stroke="#22d3ee" stroke-width="1.2" opacity="0.85" />
    <BoardText>HYDRA</BoardText>
  </Shell>
);

/** ELAD FDM receiver. */
const EladIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.elad} size={props.size} class={props.class}>
    <rect x="9" y="18" width="42" height="29" rx="3" fill="#1b2028" stroke="#596678" stroke-width="1.4" />
    <rect x="13" y="22" width="34" height="21" rx="2" fill="#0b1119" stroke="#2c3745" />
    <circle cx="8" cy="32" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="51" y="25" width="7" height="13" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M54.5 25v13" stroke="#775725" stroke-width="0.7" />
    <circle cx="19" cy="28" r="1.6" fill="#22d3ee" />
    <path d="M24 28h13M24 33h17" stroke="#5c6b7c" stroke-width="0.9" />
    <BoardText>ELAD</BoardText>
  </Shell>
);

/** RX-888 wide receiver. */
const Rx888Icon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.rx888} size={props.size} class={props.class}>
    <rect x="4" y="21" width="50" height="23" rx="3" fill="#171f2b" stroke="#52667b" stroke-width="1.4" />
    <rect x="8" y="25" width="42" height="15" rx="2" fill="#0a121d" stroke="#26364a" />
    <circle cx="6" cy="32" r="3.8" stroke="#c9a35f" stroke-width="1.4" fill="#0b1420" />
    <circle cx="14" cy="32" r="3.5" stroke="#c9a35f" stroke-width="1.3" fill="#0b1420" />
    <rect x="54" y="26" width="6" height="12" rx="1.2" fill="#b98f4c" stroke="#775725" />
    <path d="M56.8 26v12" stroke="#775725" stroke-width="0.7" />
    <circle cx="22" cy="32" r="1.8" fill="#22d3ee" />
    <path d="M27 30h15M27 34h10" stroke="#53677d" stroke-width="0.9" />
    <BoardText y={55}>RX-888</BoardText>
  </Shell>
);

/** PlutoSDR blue enclosure with two SMA connectors. */
const PlutoIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.pluto} size={props.size} class={props.class}>
    <rect x="8" y="18" width="44" height="30" rx="4" fill="#0d2433" stroke="#2b6d8c" stroke-width="1.4" />
    <rect x="12" y="22" width="36" height="22" rx="2" fill="#08121c" stroke="#1e4f68" />
    <circle cx="8" cy="26" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="40" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="26" r="1.1" fill="#c9a35f" />
    <circle cx="8" cy="40" r="1.1" fill="#c9a35f" />
    <rect x="52" y="26" width="7" height="13" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M55.5 26v13" stroke="#775725" stroke-width="0.7" />
    <circle cx="20" cy="33" r="1.7" fill="#22d3ee" />
    <path d="M25 30h14M25 36h9" stroke="#3e6a82" stroke-width="0.9" />
    <BoardText>PLUTO</BoardText>
  </Shell>
);

/** SDRplay RSP metal case. */
const SdrplayIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.sdrplay} size={props.size} class={props.class}>
    <rect x="8" y="19" width="44" height="27" rx="5" fill="#1a202a" stroke="#586577" stroke-width="1.4" />
    <rect x="12" y="23" width="35" height="19" rx="2" fill="#0b1119" stroke="#2d3745" />
    <circle cx="8" cy="32" r="4.2" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="52" y="25" width="7" height="13" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M55.5 25v13" stroke="#775725" stroke-width="0.7" />
    <circle cx="19" cy="32" r="1.8" fill="#22d3ee" />
    <path d="M24 32h16" stroke="#536475" stroke-width="0.9" />
    <BoardText>RSP</BoardText>
  </Shell>
);

/** LimeSDR board with FPGA and two SMA ports. */
const LimeIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.lime} size={props.size} class={props.class}>
    <rect x="5" y="17" width="48" height="31" rx="2" fill="#10231d" stroke="#2f6b55" stroke-width="1.4" />
    <rect x="21" y="24" width="19" height="16" rx="1.5" fill="#0a131b" stroke="#4b6172" />
    <path d="M27 29h7v7h-7z" fill="#1a2b38" />
    <circle cx="6" cy="26" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="6" cy="40" r="4" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="6" cy="26" r="1.1" fill="#c9a35f" />
    <circle cx="6" cy="40" r="1.1" fill="#c9a35f" />
    <rect x="53" y="25" width="7" height="14" rx="1.2" fill="#b98f4c" stroke="#775725" />
    <path d="M56.5 25v14" stroke="#775725" stroke-width="0.7" />
    <circle cx="45" cy="22" r="1.5" fill="#22d3ee" />
    <BoardText>LIME</BoardText>
  </Shell>
);

/** RigExpert Fobos. */
const FobosIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.fobos} size={props.size} class={props.class}>
    <rect x="7" y="20" width="47" height="24" rx="4" fill="#1a1e26" stroke="#59636f" stroke-width="1.4" />
    <rect x="11" y="24" width="39" height="16" rx="2" fill="#0a1018" stroke="#2b3542" />
    <circle cx="7" cy="32" r="4.1" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="7" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="54" y="26" width="6" height="12" rx="1.2" fill="#b98f4c" stroke="#775725" />
    <path d="M56.5 26v12" stroke="#775725" stroke-width="0.7" />
    <circle cx="18" cy="32" r="1.6" fill="#22d3ee" />
    <path d="M23 30h15M23 34h10" stroke="#53616f" stroke-width="0.9" />
    <BoardText>FOBOS</BoardText>
  </Shell>
);

/** Simulated/demo receiver. */
const DemoIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.demo} size={props.size} class={props.class}>
    <rect x="8" y="8" width="48" height="48" rx="10" fill="#0d1b28" stroke="#31637a" stroke-width="1.4" />
    <path
      d="M12 35h7l4-14 6 28 5-20 4 10h14"
      stroke="#22d3ee"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
    />
    <circle cx="44" cy="17" r="2" fill="#22d3ee" opacity="0.9" />
    <BoardText y={50}>DEMO</BoardText>
  </Shell>
);

/** Fallback SDR receiver. */
const GenericIcon = (props: { size: number; class?: string }) => (
  <Shell label={LABELS.generic} size={props.size} class={props.class}>
    <rect x="8" y="18" width="44" height="28" rx="4" fill="#131c28" stroke="#43586d" stroke-width="1.4" />
    <rect x="12" y="22" width="36" height="20" rx="2" fill="#09111b" stroke="#253649" />
    <circle cx="8" cy="32" r="4.2" stroke="#c9a35f" stroke-width="1.5" fill="#0b1420" />
    <circle cx="8" cy="32" r="1.2" fill="#c9a35f" />
    <rect x="52" y="26" width="7" height="12" rx="1.3" fill="#b98f4c" stroke="#775725" />
    <path d="M55.5 26v12" stroke="#775725" stroke-width="0.7" />
    <circle cx="21" cy="32" r="1.8" fill="#22d3ee" />
    <path d="M26 32h14" stroke="#53677d" stroke-width="0.9" />
    <BoardText>SDR</BoardText>
  </Shell>
);

const DongleIcon: Component<DongleIconProps> = (props) => {
  const kind = () => deviceKind(props.type);
  const size = () => props.size ?? 40;
  return (
    <Switch fallback={<GenericIcon size={size()} class={props.class} />}>
      <Match when={kind() === 'rtl'}>
        <RtlIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'hackrf'}>
        <HackRfIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'airspy'}>
        <AirspyIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'airspyhf'}>
        <AirspyHfIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'hydrasdr'}>
        <HydraIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'elad'}>
        <EladIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'rx888'}>
        <Rx888Icon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'pluto'}>
        <PlutoIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'sdrplay'}>
        <SdrplayIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'lime'}>
        <LimeIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'fobos'}>
        <FobosIcon size={size()} class={props.class} />
      </Match>
      <Match when={kind() === 'demo'}>
        <DemoIcon size={size()} class={props.class} />
      </Match>
    </Switch>
  );
};

export default DongleIcon;
